//! 本物の Slack・Turso・シートにはつながない (偽の送り先と、手元の SQLite)。会社名・担当の名前は架空。
use super::logins::{self, airwork_outcome, id, Accounts, Media, Outcome, State};
use super::*;
use crate::audit::fake_turso::{start_sqlite_audit, SharedConn};
use crate::handlers::job_copy_live::listings::tools::{mtg_reminder::*, proactive::*};
use axum::{extract::State as AxState, routing::post, Json, Router};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

const OWNER_MAIL: &str = "owner@example.com";

/// 休みの表が空 (土日だけ休み) の暦で呼ぶ。
fn weekends() -> BusinessCalendar {
    BusinessCalendar::default()
}
fn phase(now: DateTime<Utc>, at: NaiveTime) -> (NaiveDate, Phase) {
    super::phase(now, at, &weekends())
}
fn bruru(rows: &[Vec<String>], accounts: Option<&Accounts>, day: NaiveDate) -> State {
    logins::bruru(rows, accounts, day, &weekends())
}
fn airwork(rows: &[Vec<String>], accounts: Option<&Accounts>, day: NaiveDate) -> State {
    logins::airwork(rows, accounts, day, &weekends())
}
fn read_mtg(a: &ReminderAnswer, day: NaiveDate, shared: &HashSet<String>) -> Read {
    super::read_mtg(a, day, shared, &HashSet::new(), &weekends())
}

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
    worker_with(audit, api, staff, &[], false)
}
/// 宛先 (`メール:役割` の並び) と試しを指定して作る。
fn worker_with(
    audit: &AuditDb,
    api: &str,
    staff: Vec<(&'static str, &'static str)>,
    recipients: &[(&str, Role)],
    dry_run: bool,
) -> Worker {
    let cfg = Config {
        owner: OWNER_MAIL.into(),
        time: NaiveTime::from_hms_opt(8, 45, 0).unwrap(),
        token: "xoxb-test".into(),
        api: api.into(),
        app_url: "https://app.example.com".into(),
        recipients: recipients
            .iter()
            .map(|(email, role)| Recipient {
                email: (*email).into(),
                role: *role,
                can_view: true,
            })
            .collect(),
        dry_run,
        recipients_broken: false,
        dry_run_broken: false,
    };
    let mut w = Worker::new(cfg, audit.clone(), Arc::new(Staff(staff)));
    w.retry_wait = Duration::ZERO;
    // 状態の表はプロセスに 1 つ。並んで走るほかの試験に書き換えられないよう、名前を分ける。
    w.task = Box::leak(format!("{TASK} {}", w.claim).into_boxed_str());
    w.task_recipients = Box::leak(format!("{TASK_RECIPIENTS} {}", w.claim).into_boxed_str());
    w
}
/// 管理者の口に出る状態 (状態, 続いている数)。
fn shown(task: &str) -> (String, u32) {
    let all = crate::bg_retry::snapshot();
    let s = all.into_iter().find(|s| s.name == task).unwrap();
    (s.state, s.failures)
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
                .map(|i| {
                    (
                        i.to_string(),
                        message::Listed {
                            line: format!("• 案件{i}"),
                            earlier: vec![],
                            told: false,
                        },
                    )
                })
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
        TAKEN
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
    let mut w = worker(&audit, &api, me());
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
        let mut w = worker(&audit, &api, staff);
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
    let why = message::not_shown("応募が急に減った案件", "求人の一覧が古いままの");
    let gone = [(Kind::Drops, Read::Unread(why))];
    let seen: store::Seen = [("drops".into(), [("1".into(), "2026-12-24".into())].into())].into();
    let before = store::Before {
        seen: seen.clone(),
        ..Default::default()
    };
    let (text, after) = compose(Role::Owner, &gone, &before);
    let text = text.unwrap();
    assert!(
        text.contains(
            "⚠ 「応募が急に減った案件」は、求人の一覧が古いままのため、今日は出せません。"
        ) && !text.contains("0 件"),
        "{text}"
    );
    assert_eq!(after, seen, "比べる相手は変えない");
    let empty = |uncertain| Read::Daily {
        items: vec![],
        about: "0 件".into(),
        gaps: vec!["Zoom の予定".into()],
        notes: vec![],
        rest: vec![],
        uncertain,
        path: "/x".into(),
        weekly: BTreeMap::new(),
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
        "対象から外れた　株式会社終了（アカウントがクローズ・今日読んだ一覧）",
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
        let (text, seen) = compose(Role::Owner, &login("login_x", "媒体", state.clone()), &b);
        let text = text.unwrap();
        assert!(
            text.contains("全社（6 社）") && text.matches('•').count() == 1,
            "{text}"
        );
        // 会社ごとの状態は変えない。始めた日は、別の鍵で覚える。
        assert_eq!(seen["login_x"], b.seen["login_x"]);
        assert_eq!(seen["login_x@down"]["@down"], DAY);
        // 次の日も同じなら何も出さない (記録もそのまま)。
        let next = store::Before {
            seen: seen.clone(),
            ..Default::default()
        };
        assert_eq!(
            compose(Role::Owner, &login("login_x", "媒体", state), &next),
            (None, seen)
        );
    }
    // 次の日に 1 社だけ取れても、全社が止まった日の結果は使わない。
    let mut next = days;
    next.push(aw("2026-12-26", &names[0], &names[0], "ok", ""));
    let State::Read(c) = airwork(&next, None, d("2026-12-26")) else {
        panic!()
    };
    assert!(c.stopped.is_empty());
}

/// 全社で止まっていたのが戻った日は、先頭に 1 行出し、記録から消す。読めなかった日は記録をそのまま。
#[test]
fn all_down_ending_is_told_once_and_forgotten() {
    let list = accounts(&["株式会社甲", "株式会社乙"], &[]);
    let states = [
        (
            "login_bruru",
            "ブルル",
            bruru(
                &[
                    bruru_row(DAY, "株式会社甲", "1", "公開中", ""),
                    bruru_row(DAY, "株式会社乙", "", STOP, ""),
                ],
                Some(&list),
                d(DAY),
            ),
        ),
        (
            "login_airwork",
            "AirWork",
            airwork(
                &[
                    aw(DAY, "a", "株式会社甲", "ok", ""),
                    aw(DAY, "b", "株式会社乙", "error", "遷移せず"),
                ],
                Some(&list),
                d(DAY),
            ),
        ),
    ];
    for (key, name, state) in states {
        let mut b = before(key, &["株式会社甲"]);
        b.seen.insert(
            format!("{key}@down"),
            [("@down".into(), "2026-12-24".to_string())].into(),
        );
        let (text, seen) = compose(Role::Owner, &login(key, name, state.clone()), &b);
        let text = text.unwrap();
        assert!(
            text.contains(&format!(
                "• {name}: 全社でログインできない状態は終わりました（12/24 に知らせた分）"
            )),
            "{text}"
        );
        // 先頭に出し、続けて会社ごとの差を出す。
        assert!(
            text.find("終わりました").unwrap() < text.find("直った　株式会社甲").unwrap(),
            "{text}"
        );
        assert!(text.contains("新しく止まった　株式会社乙"), "{text}");
        assert!(!seen.contains_key(&format!("{key}@down")), "終わったら消す");
        // 会社ごとの状態がまだ無い日は、最初の日の社数が出る (`@down` とは混ぜない)。
        let mut first = store::Before::default();
        first.seen.insert(
            format!("{key}@down"),
            [("@down".into(), "2026-12-24".to_string())].into(),
        );
        let (text, seen) = compose(Role::Owner, &login(key, name, state), &first);
        let text = text.unwrap();
        assert!(
            text.contains("いま 1 社でログインできません") && text.contains("終わりました"),
            "{text}"
        );
        assert!(!seen.contains_key(&format!("{key}@down")));
        // 読めなかった日は、記録をそのまま残す。
        let unread = State::Unread(format!(
            "{name} のログインの記録は、今日は読めませんでした。"
        ));
        let (text, same) = compose(Role::Owner, &login(key, name, unread), &b);
        assert!(text.unwrap().contains("読めませんでした"));
        assert_eq!(same, b.seen);
    }
}

/// 全社で止まったと知らせた後は、1 社もログインできていない間は何も言わない (覚えた状態も変えない)。
#[test]
fn all_down_goes_on_until_someone_logs_in() {
    let names: Vec<String> = (0..30).map(|i| format!("株式会社架空{i}")).collect();
    let active: Vec<&str> = names.iter().map(String::as_str).collect();
    let list = accounts(&active, &[]);
    // `@down` と会社ごとの状態を覚えている前の記録。
    let b = |key: &str| {
        let mut b = before(key, &active[..2]);
        b.seen.insert(
            format!("{key}@down"),
            [("@down".into(), "2026-12-24".to_string())].into(),
        );
        b
    };
    // 29 社は止まり、1 社だけ通信に失敗した日。
    let mut one_failed = Vec::new();
    for n in &names[..29] {
        one_failed.push(bruru_row(DAY, n, "", STOP, "ログインできない。"));
    }
    one_failed.push(bruru_row(DAY, &names[29], "", "取得できない", "通信に失敗"));
    // 全社の行が「媒体に弾かれた」日 (ここで取得を止めた)。
    let mut blocked = Vec::new();
    for n in &names {
        blocked.push(bruru_row(
            DAY,
            n,
            "",
            "取得できない",
            "媒体に弾かれた（応答 403）。ここで取得を止めた",
        ));
    }
    // AirWork: 前の日より前の日は全社 ok、前の日は全社 login_failed、記録の日は 3 社だけ login_failed。
    let (ten, failed, refused) = (&active[..10], &active[..3], &active[3..10]);
    let mut rows = Vec::new();
    for n in ten {
        rows.push(aw("2026-12-23", n, n, "ok", ""));
        rows.push(aw("2026-12-24", n, n, "error", "login_failed=true"));
    }
    for n in failed {
        rows.push(aw(DAY, n, n, "error", "login_failed=true"));
    }
    for n in refused {
        rows.push(aw(DAY, n, n, "error", "403"));
    }
    // 途中で止まった日。行の無い会社が一覧にあるが、見ていないのでログインできたとはいえない。
    let cut = [bruru_row(
        DAY,
        &names[0],
        "",
        "取得できない",
        "媒体に弾かれた（応答 429）。ここで取得を止めた",
    )];
    let cut_list = accounts(&active[..2], &[]);
    for (key, name, state) in [
        (
            "login_bruru",
            "ブルル",
            bruru(&one_failed, Some(&list), d(DAY)),
        ),
        (
            "login_bruru",
            "ブルル",
            bruru(&blocked, Some(&list), d(DAY)),
        ),
        ("login_airwork", "AirWork", airwork(&rows, None, d(DAY))),
        (
            "login_bruru",
            "ブルル",
            bruru(&cut, Some(&cut_list), d(DAY)),
        ),
    ] {
        let State::Read(c) = &state else { panic!() };
        assert!(!c.opened, "{name}");
        let b = b(key);
        assert_eq!(
            compose(Role::Owner, &login(key, name, state), &b),
            (None, b.seen.clone()),
            "{name}"
        );
    }
}

/// 全社で止まったことは、始めた日と終わった日にだけ言う。間は 1 社もログインできていなければ何も言わない。
#[test]
fn all_down_is_told_at_start_and_end_only() {
    let names = [
        "株式会社甲",
        "株式会社乙",
        "株式会社丙",
        "株式会社丁",
        "株式会社戊",
        "株式会社己",
    ];
    let list = accounts(&names, &[]);
    // 止まった会社の行 (5 社)。
    let mut stopped = Vec::new();
    for n in &names[..5] {
        stopped.push(bruru_row(DAY, n, "", STOP, "ログインできない。"));
    }
    // 全社でログインできない日の行。
    let mut all_down = Vec::new();
    for n in &names {
        all_down.push(bruru_row(
            DAY,
            n,
            "",
            "取得できない",
            "全社でログインできない（原因は未確定）",
        ));
    }
    // 1 社だけ通信に失敗した日 (残りは止まったまま)。
    let mut one_failed = stopped.clone();
    one_failed.push(bruru_row(DAY, names[5], "", "取得できない", "通信に失敗"));
    // 求人が 0 件で行の無い会社 (己) だけログインできた日。
    let fixed = bruru(&stopped, Some(&list), d(DAY));
    let State::Read(c) = &fixed else { panic!() };
    assert!(c.opened, "行の無い会社がログインできた");
    let b = before("login_bruru", &names);
    let run = |state: State, seen: store::Seen| {
        let b = store::Before {
            seen,
            ..Default::default()
        };
        compose(Role::Owner, &login("login_bruru", "ブルル", state), &b)
    };
    let (text, seen) = run(bruru(&all_down, Some(&list), d(DAY)), b.seen);
    assert!(text.unwrap().contains("全社（"));
    let (text, seen) = run(bruru(&one_failed, Some(&list), d(DAY)), seen);
    assert_eq!(text, None);
    let (text, seen) = run(bruru(&all_down, Some(&list), d(DAY)), seen);
    assert_eq!(text, None);
    let (text, seen) = run(fixed.clone(), seen);
    let text = text.unwrap();
    assert_eq!(text.matches("終わりました").count(), 1, "{text}");
    assert!(!seen.contains_key("login_bruru@down"));
    assert_eq!(run(fixed, seen.clone()), (None, seen));
}

/// アカウントの一覧を読めなかった日は、黙らずに 1 行出す。会社名の列の見出しは「企業名」も。
#[test]
fn unread_account_list_is_told() {
    let rows = [bruru_row(DAY, "株式会社甲", "1", "公開中", "")];
    // ほかに知らせることが無い日でも出す。
    let reads = login("login_bruru", "ブルル", bruru(&rows, None, d(DAY)));
    let text = compose(Role::Owner, &reads, &Default::default()).0.unwrap();
    assert!(
        text.contains("• ブルル: アカウントの一覧を読めませんでした")
            && !text.contains("株式会社甲"),
        "{text}"
    );
    // 一覧を読めた日は出さない。
    let list = accounts(&["株式会社甲"], &[]);
    let reads = login("login_bruru", "ブルル", bruru(&rows, Some(&list), d(DAY)));
    assert_eq!(compose(Role::Owner, &reads, &Default::default()).0, None);
    for h in ["", " ", "会社名", "企業名"] {
        assert!(logins::is_company_heading(h), "{h:?}");
    }
    for h in ["会社", "企業", "ログインID", "クローズ"] {
        assert!(!logins::is_company_heading(h), "{h:?}");
    }
    // 記録を読めなかった日は出さない (`State::Read` のときだけ)。
    let unread = State::Unread("ブルル のログインの記録は、今日は読めませんでした。".into());
    let text = compose(
        Role::Owner,
        &login("login_bruru", "ブルル", unread),
        &Default::default(),
    )
    .0
    .unwrap();
    assert!(!text.contains("アカウントの一覧"), "{text}");
    // 読めなかっただけの日に、「ログインできない会社」の見出しを出さない。
    assert!(!text.contains("媒体にログインできない会社"), "{text}");
    assert!(
        text.ends_with("⚠ ブルル のログインの記録は、今日は読めませんでした。"),
        "{text}"
    );
}

/// 計算の途中・シートの設定が無い・読めなかった、を分けて普通の言葉で書く。
#[test]
fn a_missing_section_says_why_in_plain_words() {
    let text = |e: &ToolError, no_sheet, last_call| {
        settle(Read::Wait, Kind::Mtg, mtg_why(e, no_sheet), last_call).map(|r| {
            compose(Role::Owner, &[(Kind::Mtg, r)], &Default::default())
                .0
                .unwrap()
        })
    };
    let other = ToolError::Cannot("理由".into());
    // 待てる間は待つ。設定が無いときは、待っても変わらないので待たない。
    assert_eq!(text(&ToolError::Preparing, false, false), None);
    assert_eq!(text(&other, false, false), None);
    let what = "⚠ 「今日の MTG」は、";
    for (got, why) in [
        (
            text(&ToolError::Preparing, false, true),
            "まだ計算が終わっていないため",
        ),
        (
            text(&other, true, false),
            "読み先のシートがまだ設定されていないため",
        ),
        (text(&other, false, true), "元の記録を読めなかったため"),
    ] {
        let got = got.unwrap();
        assert!(
            got.ends_with(&format!("{what}{why}、今日は出せません。")),
            "{got}"
        );
        assert!(!got.contains("今日は、今日の"), "{got}");
    }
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
    let list = accounts(
        &["株式会社甲", "株式会社乙", "株式会社長文", "株式会社丙"],
        &[],
    );
    let mut state = airwork(&rows, Some(&list), d(DAY));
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
    let list = accounts(&["株式会社新規"], &[]);
    let reads = login("login_bruru", "ブルル", bruru(&rows, Some(&list), d(DAY)));
    let (text, seen) = compose(Role::Owner, &reads, &Default::default());
    let text = text.unwrap();
    assert!(text.contains("いま 1 社でログインできません") && !text.contains("新規"));
    assert_eq!(seen["login_bruru"].len(), 1);
    for role in [Role::Cs, Role::Manager] {
        assert_eq!(
            compose(role, &reads, &Default::default()),
            (None, Default::default()),
            "{role:?}"
        );
    }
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
        mark: String::new(),
    }
}
fn card(company: &str, time: Option<&str>, kind: SourceKind, items: Vec<Item>) -> DealCard {
    deal_card("1", company, company, DAY, time, &[kind], items)
}
/// 取引名・予定の日・出どころを自由に作るカード。
fn deal_card(
    id: &str,
    company: &str,
    deal: &str,
    date: &str,
    time: Option<&str>,
    kinds: &[SourceKind],
    items: Vec<Item>,
) -> DealCard {
    DealCard {
        deal_id: id.into(),
        deal_name: deal.into(),
        company: company.into(),
        owner_name: "担当A".into(),
        hubspot_url: String::new(),
        page_url: format!("/app/job-copy?deal={id}"),
        upcoming: vec![Upcoming {
            date: date.into(),
            time: time.map(Into::into),
            sources: kinds
                .iter()
                .map(|kind| MeetingSource {
                    kind: *kind,
                    detail: String::new(),
                    how: String::new(),
                })
                .collect(),
        }],
        last_mtg: None,
        minutes_date: (!items.is_empty()).then(|| "2026-12-11".into()),
        minutes_note: String::new(),
        items,
        hidden_items: None,
        mails: vec![],
        applicant_mails: 0,
        unsummarized_calls: vec![],
        unsummarized_count: 0,
        indeed: None,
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
            no_live: false,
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
        earlier: vec![],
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
    let none: HashSet<String> = HashSet::new();
    let mut r = drops_answer();
    assert!(
        matches!(read_drops(&r, d(DAY), now, &none), Read::Listed { ref now, .. } if now.len() == 3)
    );
    r.recent_to = Some(d("2026-12-06"));
    assert!(matches!(read_drops(&r, d(DAY), now, &none), Read::Unread(w) if w.contains("12/6")));
    r.recent_to = None;
    assert!(matches!(
        read_drops(&r, d(DAY), now, &none),
        Read::Unread(_)
    ));
    let mut r = drops_answer();
    r.listings_at = jst("2026-12-22T08:00").to_rfc3339();
    assert!(matches!(
        read_drops(&r, d(DAY), now, &none),
        Read::Unread(_)
    ));
    r.computed_at = jst("2026-12-24T08:00").to_rfc3339();
    assert_eq!(read_drops(&r, d(DAY), now, &none), Read::Wait);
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
        (Kind::Mtg, read_mtg(&answer, d(DAY), &HashSet::new())),
        (
            Kind::Drops,
            read_drops(
                &drops_answer(),
                d(DAY),
                jst("2026-12-25T08:45"),
                &HashSet::new(),
            ),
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
        "1 件・うち弊社の作業が残る会社 1 件・記録は 12/24 時点",
        "弊社の作業 2 件（期限を過ぎた 2 件）",
        "お客様の作業 1 件",
        "架空物流株式会社",
        "手を打った後",
        "新しく止まった　株式会社サンプル商事（ID かパスワードが違う）",
        "直った　見本フーズ株式会社",
        "⚠ AirWork のログインの記録は、新しい分が届いていません。",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    for ng in ["応募者", "夜勤", "前からある会社", "0 件", "見本運輸"] {
        assert!(!text.contains(ng), "{ng}\n{text}");
    }
}

// ───────── PR #746 のレビューで直した点 ─────────

/// 1. 3 行の MTG が 20 件・長い会社名でも、どの枠も 3,000 字以内。
#[test]
fn every_block_fits_slack() {
    let long = "&架空".repeat(80);
    for name in ["架空製作所株式会社", long.as_str()] {
        let mut c = card(
            name,
            Some("14:00"),
            SourceKind::Zoom,
            vec![item("a", Who::Ours, true), item("b", Who::Customer, false)],
        );
        c.owner_name = name.into();
        let answer = ReminderAnswer {
            cards: vec![c; 20],
            data_day: Some(d(DAY)),
            gaps: vec![Gap {
                what: long.repeat(20),
                plans: true,
            }],
            ..Default::default()
        };
        let text = message::compose(
            d(DAY),
            Role::Owner,
            &[(Kind::Mtg, read_mtg(&answer, d(DAY), &HashSet::new()))],
            &Default::default(),
            "https://a-rather-long-host-name.example.com",
        )
        .text
        .unwrap();
        let body = text.body("U0TEST");
        let blocks = body["blocks"].as_array().unwrap();
        assert!(blocks.len() <= 50);
        let sizes: Vec<usize> = blocks[1..]
            .iter()
            .map(|b| b["text"]["text"].as_str().unwrap().chars().count())
            .collect();
        assert!(sizes.iter().all(|n| *n <= 3_000), "{sizes:?}");
        assert_eq!(words(&body).matches("*14:00*").count(), 20);
    }
}

/// 2. Slack が「途中で失敗した」と返したら、届いたか分からないとして送り直さない。
#[tokio::test]
async fn partial_failure_is_not_resent() {
    for error in ["internal_error", "fatal_error"] {
        let (audit, conn) = start_sqlite_audit().await;
        let (api, sent) = slack(vec![
            (200, json!({"ok": false, "error": error})),
            accepted(),
        ])
        .await;
        let mut w = worker(&audit, &api, me());
        let now = jst("2026-12-24T08:45");
        w.deliver(d("2026-12-24"), now, &listed(&["1"]))
            .await
            .unwrap();
        assert_eq!(sent.lock().unwrap().len(), 1, "{error}");
        assert_eq!(statuses(&conn)[0].1, "unknown");
    }
}

/// 3a. 送れなかった日は、知らせることが無い日をまたいでも、次に届く 1 通の頭に書く。
#[tokio::test]
async fn undelivered_days_survive_a_quiet_day() {
    let (audit, _) = start_sqlite_audit().await;
    let refused = || (200, json!({"ok": false, "error": "not_authed"}));
    let (api, sent) = slack(vec![
        accepted(),
        refused(),
        refused(),
        refused(),
        accepted(),
    ])
    .await;
    let mut w = worker(&audit, &api, me());
    let now = jst("2026-12-24T08:45");
    for (day, ids, want) in [
        ("2026-12-22", vec!["1"], store::SENT),
        ("2026-12-23", vec!["1", "2"], store::FAILED),
        ("2026-12-24", vec!["1"], store::QUIET),
        ("2026-12-25", vec!["1", "3"], store::SENT),
    ] {
        assert_eq!(
            w.deliver(d(day), now, &listed(&ids)).await.unwrap(),
            want,
            "{day}"
        );
    }
    let text = words(sent.lock().unwrap().last().unwrap());
    assert!(
        text.contains("12/23 の知らせは、送れませんでした"),
        "{text}"
    );
    // 届いた後は、もう書かない。
    w.deliver(d("2026-12-28"), now, &listed(&["1", "3", "4"]))
        .await
        .unwrap();
    assert!(!words(sent.lock().unwrap().last().unwrap()).contains("送れませんでした"));
}

/// 3b. 動かしていたのに行が無い平日も数える。動かす前の日・止めていた日・土日は数えない。
#[tokio::test]
async fn missing_weekdays_count_only_while_switched_on() {
    let (audit, conn) = start_sqlite_audit().await;
    let w = worker(&audit, "http://127.0.0.1:1", me());
    let failed = |day: &'static str| {
        let (audit, w) = (audit.clone(), &w);
        async move {
            store::before(&audit, d(day), OWNER_MAIL, &weekends(), |x| w.end(x))
                .await
                .unwrap()
                .failed
        }
    };
    let on = Some(OWNER_MAIL);
    // 一度も動かしていなければ、止まっていることは書かない。
    store::switch(&audit, None, jst("2026-12-01T09:00"))
        .await
        .unwrap();
    assert!(statuses(&conn).is_empty() && failed("2026-12-25").await.is_empty());
    // 12/14 (月) の昼に動かし、12/17 (木) の昼に止め、12/22 (火) の朝に動かした。
    store::switch(&audit, on, jst("2026-12-14T12:00"))
        .await
        .unwrap();
    store::switch(&audit, on, jst("2026-12-15T12:00"))
        .await
        .unwrap();
    store::switch(&audit, None, jst("2026-12-17T12:00"))
        .await
        .unwrap();
    store::switch(&audit, None, jst("2026-12-18T12:00"))
        .await
        .unwrap();
    store::switch(&audit, on, jst("2026-12-22T08:00"))
        .await
        .unwrap();
    assert_eq!(statuses(&conn).len(), 3, "切り替えたときだけ書く");
    let days = [
        "2026-12-15",
        "2026-12-16",
        "2026-12-17",
        "2026-12-22",
        "2026-12-23",
    ];
    assert_eq!(failed("2026-12-24").await, days.map(d));
    // 宛先を替えたら、前の人の日は数えない。
    store::switch(&audit, Some("other@example.com"), jst("2026-12-23T12:00"))
        .await
        .unwrap();
    assert_eq!(failed("2026-12-28").await, days.map(d));
}

/// 3d. 「止めた」を残すのは本番 (Render) だけ。手元や試しのプロセスが本番の DB につながっても書かない。
#[test]
fn stopped_is_recorded_only_on_render() {
    assert!(!records_stopped(false, false), "手元では書かない");
    assert!(records_stopped(false, true));
    assert!(!records_stopped(true, true), "動かしているときは止めない");
    assert!(!records_stopped(true, false));
}

/// 3c. 続けて届いていない日数が、管理者の口に出る。
#[tokio::test]
async fn undelivered_days_show_up_for_admins() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, _) = slack(vec![accepted()]).await;
    let mut w = worker(&audit, &api, me());
    store::switch(&audit, Some(OWNER_MAIL), jst("2026-12-21T08:00"))
        .await
        .unwrap();
    let task = w.task;
    let now = || shown(task);
    w.report(d("2026-12-22"), jst("2026-12-22T08:00")).await;
    assert_eq!(now(), ("retrying".into(), 1));
    w.report(d("2026-12-24"), jst("2026-12-24T08:00")).await;
    assert_eq!(now(), ("stuck".into(), 3));
    w.deliver(d("2026-12-24"), jst("2026-12-24T08:45"), &listed(&["1"]))
        .await
        .unwrap();
    w.report(d("2026-12-25"), jst("2026-12-24T08:45")).await;
    assert_eq!(now(), ("ok".into(), 0));
    broken(task);
    assert_eq!(now(), ("stuck".into(), 1), "始められなかったときも見える");
}

/// 3e. 並んで走るほかの Worker が今日の分を終えても、こちらの状態は変わらない。
/// 前は試験の全部が本番と同じ名前に書いていて、書いてから読むまでの間に「ok・0 日」に変わることがあった
/// (#819 の CI で 3c が落ちた)。
#[tokio::test]
async fn another_worker_finishing_does_not_change_our_state() {
    let (audit, _) = start_sqlite_audit().await;
    let ours = worker(&audit, "http://127.0.0.1:1", me());
    let on = jst("2026-12-21T08:00");
    store::switch(&audit, Some(OWNER_MAIL), on).await.unwrap();
    ours.report(d("2026-12-22"), jst("2026-12-22T08:00")).await;

    let (audit, _) = start_sqlite_audit().await;
    let (api, _) = slack(vec![accepted()]).await;
    let mut other = worker(&audit, &api, me());
    other
        .round(d(DAY), jst("2026-12-25T08:45"), collected())
        .await;
    assert_eq!(shown(other.task), ("ok".into(), 0), "終えた側は書いている");
    assert_eq!(shown(ours.task), ("retrying".into(), 1));

    // 本番の名前は変えていない (管理者の口・見張りの表が読む)。
    let real = Worker::new(ours.cfg, audit, Arc::new(Staff(me())));
    assert_eq!(
        (real.task, real.task_recipients),
        ("job_copy.notice_dm", "朝の知らせの宛先")
    );
}

/// 3f. 届いていない日数は日本の日付で数える。UTC ではまだ前の日の 4 時でも、昼でも、同じ数になる。
#[tokio::test]
async fn undelivered_days_do_not_depend_on_the_hour() {
    let (audit, _) = start_sqlite_audit().await;
    let w = worker(&audit, "http://127.0.0.1:1", me());
    let on = jst("2026-12-21T08:00");
    store::switch(&audit, Some(OWNER_MAIL), on).await.unwrap();
    for at in ["00:00", "04:19", "08:59", "09:00", "12:00", "23:59"] {
        let now = jst(&format!("2026-12-24T{at}"));
        let (day, _) = phase(now, w.cfg.time);
        assert_eq!(day, d("2026-12-24"), "{at}");
        w.report(day, now).await;
        assert_eq!(shown(w.task), ("stuck".into(), 3), "{at}");
        assert_eq!(shown(w.task_recipients), ("ok".into(), 0), "{at}");
    }
}

/// 4. 契約の一覧を読めない日は、社数だけを書き、覚えた状態を変えない。
/// 11. 1 つの読み取りが終わらなくても、上限で切り上げ、読めたものは使う。
#[tokio::test(start_paused = true)]
async fn unread_contracts_give_a_count_only_and_reads_are_bounded() {
    let rows = [
        bruru_row(DAY, "株式会社甲", "", STOP, ""),
        bruru_row(DAY, "株式会社乙", "", STOP, ""),
        bruru_row(DAY, "株式会社丙", "", STOP, ""),
    ];
    let list = accounts(&["株式会社甲", "株式会社乙", "株式会社丙"], &[]);
    let state = || async { Ok::<_, String>(bruru(&rows, Some(&list), d(DAY))) };
    let start = tokio::time::Instant::now();
    let (media, retry) =
        logins::read_with(std::future::pending(), state(), std::future::pending()).await;
    assert!(retry, "待てる間はやり直す");
    assert!(start.elapsed() <= logins::LIMIT + Duration::from_secs(1));
    let b = before("login_bruru", &["甲"]);
    let (text, seen) = compose(Role::Owner, &[(Kind::Logins, Read::Logins(media))], &b);
    let text = text.unwrap();
    assert!(
        text.contains("契約を確かめられない会社が 2 社") && !text.contains("新しく止まった"),
        "{text}"
    );
    assert!(text.contains("AirWork のログインの記録は、今日は読めませんでした。"));
    assert_eq!(seen, b.seen);

    // 読めた日は、契約が終わった会社を出さない。
    let contracts = HashMap::from([("乙".to_string(), false), ("丙".to_string(), true)]);
    let (media, _) = logins::read_with(async { Ok(contracts) }, state(), async {
        Err("X が未設定".into())
    })
    .await;
    let text = compose(Role::Owner, &[(Kind::Logins, Read::Logins(media))], &b)
        .0
        .unwrap();
    assert!(
        text.contains("新しく止まった　株式会社丙") && !text.contains("株式会社乙"),
        "{text}"
    );
}

/// 5. 今日の記録でない「直った」と、最初の日の社数に、いつの記録かを添える。
#[test]
fn older_records_carry_their_date() {
    let rows = [
        aw("2026-12-24", "a", "株式会社甲", "ok", ""),
        aw(DAY, "a", "株式会社甲", "error", "403"),
        aw("2026-12-24", "b", "株式会社乙", "error", "遷移せず"),
    ];
    let list = accounts(&["株式会社甲", "株式会社乙"], &[]);
    let reads = login(
        "login_airwork",
        "AirWork",
        airwork(&rows, Some(&list), d(DAY)),
    );
    let text = compose(Role::Owner, &reads, &before("login_airwork", &["甲"]))
        .0
        .unwrap();
    assert!(
        text.contains("直った　株式会社甲（12/24 の記録）"),
        "{text}"
    );
    let text = compose(Role::Owner, &reads, &Default::default()).0.unwrap();
    assert!(
        text.contains("いま 1 社でログインできません（うち 1 社は、前の日の記録）"),
        "{text}"
    );
}

/// 6. ログイン ID を直した会社は、古い ID の失敗を見ない。2 つとも使っている会社は、片方が止まれば止まったまま。
#[test]
fn a_replaced_login_id_does_not_keep_the_company_stopped() {
    let rows = [
        aw(
            "2026-12-24",
            "old",
            "株式会社甲",
            "error",
            "login_failed=true",
        ),
        aw(DAY, "new", "株式会社甲", "ok", ""),
        aw(
            "2026-12-24",
            "x",
            "株式会社乙",
            "error",
            "login_failed=true",
        ),
        aw(DAY, "x", "株式会社乙", "error", "403"),
        aw(DAY, "y", "株式会社乙", "ok", ""),
    ];
    let State::Read(c) = airwork(&rows, None, d(DAY)) else {
        panic!()
    };
    assert!(c.ok.contains_key(&id("甲")) && !c.stopped.contains_key(&id("甲")));
    assert!(c.stopped.contains_key(&id("乙")));
}

/// 6b. 2 つの ID を前から使う会社は、片方だけ取れた日に「直った」としない (前の状態のまま)。
#[test]
fn two_login_ids_do_not_look_fixed_when_only_one_is_tried() {
    let rows = [
        aw(
            "2026-12-24",
            "x",
            "株式会社乙",
            "error",
            "login_failed=true",
        ),
        aw("2026-12-24", "y", "株式会社乙", "ok", ""),
        aw(DAY, "y", "株式会社乙", "ok", ""),
    ];
    let list = accounts(&["株式会社乙"], &[]);
    let state = airwork(&rows, Some(&list), d(DAY));
    let State::Read(c) = &state else { panic!() };
    assert!(
        c.stopped.is_empty() && c.ok.is_empty(),
        "どちらか分からない"
    );
    let b = before("login_airwork", &["乙"]);
    assert_eq!(
        compose(Role::Owner, &login("login_airwork", "AirWork", state), &b),
        (None, b.seen.clone()),
        "「直った」と出さず、前の状態を残す"
    );
}

/// 6c. x の最後の記録が通信の失敗の行でも、その日も含めて比べる (失敗の行も記録として数える)。
#[test]
fn two_login_ids_count_failed_rows_as_records() {
    let rows = [
        aw(
            "2026-12-23",
            "x",
            "株式会社乙",
            "error",
            "login_failed=true",
        ),
        aw("2026-12-24", "x", "株式会社乙", "error", "403"),
        aw("2026-12-24", "y", "株式会社乙", "ok", ""),
        aw(DAY, "y", "株式会社乙", "ok", ""),
    ];
    let list = accounts(&["株式会社乙"], &[]);
    let state = airwork(&rows, Some(&list), d(DAY));
    let State::Read(c) = &state else { panic!() };
    assert!(
        c.stopped.is_empty() && c.ok.is_empty(),
        "どちらか分からない"
    );
    let b = before("login_airwork", &["乙"]);
    assert_eq!(
        compose(Role::Owner, &login("login_airwork", "AirWork", state), &b),
        (None, b.seen.clone()),
        "「直った」と出さず、前の状態を残す"
    );
}

/// 7. クローズになった会社は、失敗の記録が残っていても「新しく止まった」としない。
#[test]
fn closed_accounts_win_over_old_failures() {
    let rows = [aw(DAY, "a", "株式会社甲", "error", "遷移せず")];
    let list = accounts(&["株式会社乙"], &["株式会社甲"]);
    let reads = login(
        "login_airwork",
        "AirWork",
        airwork(&rows, Some(&list), d(DAY)),
    );
    assert_eq!(
        compose(Role::Owner, &reads, &before("login_airwork", &[])).0,
        None
    );
    let (text, seen) = compose(Role::Owner, &reads, &before("login_airwork", &["甲"]));
    assert!(text
        .unwrap()
        .contains("対象から外れた　株式会社甲（アカウントがクローズ・今日読んだ一覧）"));
    assert!(seen["login_airwork"].is_empty());
}

/// 8. どの案件か分からない Zoom の予定だけの日も、黙らない。
#[test]
fn unlinked_zoom_alone_is_told() {
    let mut answer = ReminderAnswer {
        data_day: Some(d(DAY)),
        ..Default::default()
    };
    let text = |a: &ReminderAnswer| {
        compose(
            Role::Owner,
            &[(Kind::Mtg, read_mtg(a, d(DAY), &HashSet::new()))],
            &Default::default(),
        )
        .0
    };
    assert_eq!(text(&answer), None);
    answer.unlinked_zoom.push(UnlinkedZoom {
        date: DAY.into(),
        time: None,
        topic: "秘密の件名".into(),
        host_name: String::new(),
        reason: String::new(),
    });
    let text = text(&answer).unwrap();
    assert!(
        text.contains("どの案件か分からない Zoom の予定が 1 件"),
        "{text}"
    );
    assert!(!text.contains("秘密") && !text.contains("言い切れません"));
}

/// 9. 15 日以上読めなかった後も、前からの案件を「新しい」としない。外れて 14 日を過ぎて戻ったものは新しい。
#[test]
fn long_unread_gap_does_not_make_old_ones_new() {
    let run = |day: &str, ids: &[&str], seen: store::Seen| {
        let b = store::Before {
            seen,
            ..Default::default()
        };
        let c = message::compose(
            d(day),
            Role::Owner,
            &listed(ids),
            &b,
            "https://a.example.com",
        );
        (c.text.map(|t| t.plain()), c.seen)
    };
    let (_, seen) = run("2026-12-01", &["1", "2"], Default::default());
    let (text, seen) = run("2026-12-25", &["1", "2", "3"], seen);
    let text = text.unwrap();
    assert!(
        text.contains("新しく入った 1 件") && text.contains("案件3"),
        "{text}"
    );
    // 読めている間に 14 日を過ぎて外れていたら、忘れる。
    let (_, seen) = run("2027-01-05", &["1"], seen);
    let (_, seen) = run("2027-01-15", &["1"], seen);
    assert!(run("2027-01-18", &["1", "2"], seen)
        .0
        .unwrap()
        .contains("案件2"));
}

/// 10. 約束の文は載せない。小さい点: 名前の中の飾り・呼び出しが働かない。
#[test]
fn promise_text_is_not_shown_and_names_are_plain() {
    let secret = "山田太郎に 090・1234・5678 で連絡する";
    let c = card(
        "*太字*`コード`_a_~b~ @here #general",
        Some("14:00"),
        SourceKind::Zoom,
        vec![item(secret, Who::Ours, true)],
    );
    let answer = ReminderAnswer {
        cards: vec![c],
        data_day: Some(d(DAY)),
        ..Default::default()
    };
    let text = message::compose(
        d(DAY),
        Role::Owner,
        &[(Kind::Mtg, read_mtg(&answer, d(DAY), &HashSet::new()))],
        &Default::default(),
        "https://a.example.com",
    )
    .text
    .unwrap();
    let body = text.body("U0TEST");
    let all = words(&body);
    assert!(all.contains("弊社の作業 1 件（期限を過ぎた 1 件）"));
    assert!(!all.contains("山田") && !all.contains("1234"), "{all}");
    assert!(all.contains("＊太字＊｀コード｀＿a＿～b～"), "{all}");
    let blocks = body["blocks"].as_array().unwrap();
    assert!(blocks[1..].iter().all(|b| b["text"]["verbatim"] == true));
}

// ───────── 指示書 B: MTG の並べ方・会社の見分け・契約の切り替え ─────────

/// B1. 会社の多い日: 期限を過ぎた作業のある会社が先、その中は時刻の順、時刻の無いものは最後。
/// メールからの推定の時刻不明は件数に入れない。並べなかった会社は 1 行だけ。
#[test]
fn meetings_list_only_companies_with_our_work() {
    let day = d("2026-12-24");
    let ours = |overdue: bool| item("作業", Who::Ours, overdue);
    let answer = ReminderAnswer {
        cards: vec![
            deal_card(
                "1",
                "株式会社甲",
                "株式会社甲",
                "2026-12-24",
                Some("15:00"),
                &[SourceKind::Zoom],
                vec![ours(true)],
            ),
            deal_card(
                "2",
                "株式会社乙",
                "株式会社乙",
                "2026-12-24",
                Some("10:00"),
                &[SourceKind::Zoom],
                vec![ours(true)],
            ),
            deal_card(
                "3",
                "株式会社丙",
                "株式会社丙",
                "2026-12-24",
                None,
                &[SourceKind::Minutes],
                vec![ours(true)],
            ),
            deal_card(
                "4",
                "株式会社丁",
                "株式会社丁",
                "2026-12-24",
                Some("09:00"),
                &[SourceKind::Zoom],
                vec![ours(false)],
            ),
            // お客様の作業だけ・だれのものか分からないものだけ・作業なし。
            deal_card(
                "5",
                "株式会社戊",
                "株式会社戊",
                "2026-12-24",
                Some("11:00"),
                &[SourceKind::Zoom],
                vec![item("作業", Who::Customer, false)],
            ),
            deal_card(
                "6",
                "株式会社己",
                "株式会社己",
                "2026-12-24",
                Some("13:00"),
                &[SourceKind::Zoom],
                vec![item("作業", Who::Unknown, false)],
            ),
            deal_card(
                "7",
                "株式会社庚",
                "株式会社庚",
                "2026-12-24",
                Some("14:00"),
                &[SourceKind::Zoom],
                vec![],
            ),
            // メールからの推定だけで時刻が無いもの（並べず、件数にも入れない）。
            deal_card(
                "8",
                "株式会社辛",
                "株式会社辛",
                "2026-12-24",
                None,
                &[SourceKind::Mail],
                vec![ours(true)],
            ),
            // メールからの推定でも時刻があれば残る。
            deal_card(
                "9",
                "株式会社壬",
                "株式会社壬",
                "2026-12-24",
                Some("16:00"),
                &[SourceKind::Mail],
                vec![],
            ),
        ],
        data_day: Some(d("2026-12-23")),
        ..Default::default()
    };
    let text = compose(
        Role::Owner,
        &[(Kind::Mtg, read_mtg(&answer, day, &HashSet::new()))],
        &Default::default(),
    )
    .0
    .unwrap();
    // 8 件（推定の時刻不明 1 件を除く）・うち並べるのは 4 件。
    assert!(
        text.contains("8 件・うち弊社の作業が残る会社 4 件・記録は 12/23 時点"),
        "{text}"
    );
    // 期限を過ぎた作業がある会社が先。その中は時刻の順、時刻の分からないものは最後。
    let pos = |name: &str| {
        text.find(name)
            .unwrap_or_else(|| panic!("{name} が並んでいるはず: {text}"))
    };
    assert!(pos("株式会社乙") < pos("株式会社甲"), "{text}");
    assert!(pos("株式会社甲") < pos("株式会社丙"), "{text}");
    assert!(pos("株式会社丙") < pos("株式会社丁"), "{text}");
    assert!(text.contains("• *時刻不明* "), "{text}");
    // 並べなかった 4 件は 1 行だけ（並べる数の上限では切らない）。
    assert!(
        text.contains(
            "ほか 4 件は、弊社の作業が見つかっていません（お客様の作業だけ・だれの作業か分からないものを含む）。<https://app.example.com/app/mtg-reminder?owner=all&amp;days=1|画面で見る>"
        ),
        "{text}"
    );
    // 並べなかった会社の名前は出さない。推定の時刻不明は残りの数にも入らない。
    for name in [
        "株式会社戊",
        "株式会社己",
        "株式会社庚",
        "株式会社壬",
        "株式会社辛",
    ] {
        assert!(!text.contains(name), "{name}\n{text}");
    }
}

/// B1. 項目が 0 件でも、並べなかった会社の 1 行だけなら出す。
#[test]
fn meetings_with_no_our_work_still_tell_the_rest() {
    let answer = ReminderAnswer {
        cards: vec![
            deal_card(
                "1",
                "株式会社甲",
                "株式会社甲",
                DAY,
                Some("10:00"),
                &[SourceKind::Zoom],
                vec![item("作業", Who::Customer, false)],
            ),
            deal_card(
                "2",
                "株式会社乙",
                "株式会社乙",
                DAY,
                Some("11:00"),
                &[SourceKind::Zoom],
                vec![],
            ),
        ],
        data_day: Some(d(DAY)),
        ..Default::default()
    };
    let text = compose(
        Role::Owner,
        &[(Kind::Mtg, read_mtg(&answer, d(DAY), &HashSet::new()))],
        &Default::default(),
    )
    .0
    .unwrap();
    assert!(
        text.contains("ほか 2 件は、弊社の作業が見つかっていません"),
        "{text}"
    );
    assert!(
        !text.contains("株式会社甲") && !text.contains("株式会社乙"),
        "{text}"
    );
}

/// B2. 同じ会社が並ぶ・別の契約があるときの短い名前。
#[test]
fn short_names_are_made_from_the_deal_name() {
    let none: HashSet<String> = HashSet::new();
    // 1 件だけなら足さない。
    assert_eq!(
        message::labels(&[("株式会社甲", "継続②＿株式会社甲")], &none),
        vec![None]
    );
    let shared: HashSet<String> = ["架空運輸".to_string(), "甲".to_string()]
        .into_iter()
        .collect();
    let rows = [
        (
            "架空運輸株式会社",
            "サブスク継続②＿架空運輸株式会社　水戸営業所",
        ),
        ("株式会社甲", "継続②＿株式会社甲"),
        ("株式会社甲", "継続①＿株式会社甲＿本社"),
        ("株式会社甲", "継続②＿株式会社甲＿本社"),
    ];
    assert_eq!(
        message::labels(&rows, &shared),
        vec![
            Some("水戸営業所".to_string()),
            Some("継続②".to_string()),
            Some("継続① 本社".to_string()),
            Some("継続② 本社".to_string()),
        ]
    );
    // 全角と半角の違いで外れない。会社名が見つからなければ取引名の全体。
    let rows = [
        ("株式会社ＡＢＣ．Ｄ", "継続＿株式会社ABC.D　本社"),
        ("株式会社ＡＢＣ．Ｄ", "別の取引名"),
    ];
    let shared: HashSet<String> = ["abcd".to_string()].into_iter().collect();
    assert_eq!(
        message::labels(&rows, &shared),
        vec![Some("本社".to_string()), Some("別の取引名".to_string())]
    );
    // 20 字を超えたら切って「…」。前後の空白と、かっこの片割れは除く。
    let long = "あ".repeat(25);
    let deal = format!("継続＿株式会社甲＿{long}）");
    let rows = [
        ("株式会社甲", deal.as_str()),
        ("株式会社甲", "継続＿株式会社甲＿（本社"),
    ];
    assert_eq!(
        message::labels(&rows, &none),
        vec![
            Some(format!("{}…", "あ".repeat(20))),
            Some("本社".to_string())
        ]
    );
}

/// B2. 文では、会社名のリンクの後ろに短い名前を付ける（MTG と、応募が急に減った案件の両方）。
#[test]
fn short_names_follow_the_company_link() {
    let none: HashSet<String> = HashSet::new();
    let answer = ReminderAnswer {
        cards: vec![
            deal_card(
                "1",
                "株式会社甲",
                "継続①＿株式会社甲＿本社",
                DAY,
                Some("10:00"),
                &[SourceKind::Zoom],
                vec![item("作業", Who::Ours, false)],
            ),
            deal_card(
                "2",
                "株式会社甲",
                "継続②＿株式会社甲＿本社",
                DAY,
                Some("11:00"),
                &[SourceKind::Zoom],
                vec![item("作業", Who::Ours, false)],
            ),
        ],
        data_day: Some(d(DAY)),
        ..Default::default()
    };
    let text = compose(
        Role::Owner,
        &[(Kind::Mtg, read_mtg(&answer, d(DAY), &none))],
        &Default::default(),
    )
    .0
    .unwrap();
    for want in ["|株式会社甲>〔継続① 本社〕", "|株式会社甲>〔継続② 本社〕"]
    {
        assert!(text.contains(want), "{want}\n{text}");
    }
    // 応募が急に減った案件も同じ。
    let mut r = drops_answer();
    r.open[0].items[0].deal_name = "継続①＿架空物流株式会社＿水戸営業所".into();
    r.open[0].items[1].company = "架空物流株式会社".into();
    r.open[0].items[1].deal_name = "継続②＿架空物流株式会社＿水戸営業所".into();
    let lines = message::drops(&r, &none);
    assert!(
        lines["11"]
            .line
            .contains("|架空物流株式会社>〔継続① 水戸営業所〕"),
        "{:?}",
        lines["11"].line
    );
    assert!(
        lines["12"]
            .line
            .contains("|架空物流株式会社>〔継続② 水戸営業所〕"),
        "{:?}",
        lines["12"].line
    );
    // 1 社 1 件のときは付けない。
    assert!(!lines["13"].line.contains("〔"), "{:?}", lines["13"].line);
}

/// B3. 契約が切り替わっただけの案件（①が終わり、同じ求人が②に付く）は「新しく減った」と出さない。
#[test]
fn a_switched_contract_is_not_new() {
    let now = jst("2026-12-25T08:45");
    let none: HashSet<String> = HashSet::new();
    let mut b = store::Before::default();
    b.seen.insert(
        "drops".into(),
        [
            ("1".to_string(), "2026-12-24".to_string()),
            ("12".to_string(), "2026-12-24".to_string()),
            ("13".to_string(), "2026-12-24".to_string()),
        ]
        .into(),
    );
    let run = |earlier: Vec<String>| {
        let mut r = drops_answer();
        r.open[0].items[0].earlier = earlier;
        compose(
            Role::Owner,
            &[(Kind::Drops, read_drops(&r, d(DAY), now, &none))],
            &b,
        )
    };
    // 前の契約の番号を見ていなければ、新しい。
    let (text, _) = run(vec![]);
    let text = text.unwrap();
    assert!(
        text.contains("新しく入った 1 件") && text.contains("deal=11"),
        "{text}"
    );
    // ①の番号を前に見ていて、②が earlier=[①] で出たら、新しいに入れない。
    let (text, seen) = run(vec!["1".to_string()]);
    assert_eq!(text, None);
    // 記録に残すのは今の番号だけ。
    assert_eq!(seen["drops"]["11"], DAY);
}

// ───────── 宛先 (2026-12-30) ─────────

const CS_A: &str = "cs-a@example.com";
const CS_B: &str = "cs-b@example.com";
const MGR: &str = "manager@example.com";

fn staff_all() -> Vec<(&'static str, &'static str)> {
    vec![
        (OWNER_MAIL, "U0TEST"),
        (CS_A, "U0CSA"),
        (CS_B, "U0CSB"),
        (MGR, "U0MGR"),
    ]
}

/// 取引 11 (担当 A)・12 (担当 B)・13 (担当なし) の MTG と急に減った案件、ログインの記録。
/// 会社名・担当の名前は架空。
fn collected() -> Collected {
    let rows = [bruru_row(DAY, "株式会社新規", "", STOP, "")];
    let list = accounts(&["株式会社新規"], &[]);
    Collected {
        drops: Ok(drops_answer()),
        mtg: Ok(ReminderAnswer {
            cards: vec![
                deal_card(
                    "11",
                    "架空物流株式会社",
                    "架空物流株式会社",
                    DAY,
                    Some("10:00"),
                    &[SourceKind::Zoom],
                    vec![item("応募者（名前）へ連絡する", Who::Ours, true)],
                ),
                deal_card(
                    "12",
                    "前からある会社",
                    "前からある会社",
                    DAY,
                    Some("14:00"),
                    &[SourceKind::Zoom],
                    vec![item("写真を 3 枚送る", Who::Ours, false)],
                ),
            ],
            data_day: Some(d("2026-12-24")),
            ..Default::default()
        }),
        logins: vec![Media {
            key: "login_bruru",
            name: "ブルル",
            state: bruru(&rows, Some(&list), d(DAY)),
        }],
        shared: HashSet::new(),
        consultants: Some(
            [
                ("11".to_string(), "1".to_string()),
                ("12".to_string(), "2".to_string()),
            ]
            .into(),
        ),
        owner_ids: Some(vec![
            (CS_A.to_string(), "1".to_string()),
            (CS_B.to_string(), "2".to_string()),
        ]),
        weekly: None,
        // マネージャーは、担当 A のユニットのユニット長。担当 B は別のユニット。
        units: Some(crate::flow::units::Units::for_test(
            &[(CS_A, "A"), (CS_B, "B")],
            &[("A", MGR)],
            &[],
        )),
        units_later: false,
        cal: weekends(),
        watch: Read::Plain(Vec::new()),
    }
}

/// オーナーには「止まっているもの」「やること」の順。ほかの宛先には「やること」が先頭。
#[test]
fn the_flow_section_comes_after_the_watch_section() {
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let kinds = |role: Role| {
        let mut reads = collected().reads(day, now, &Audience { role, only: None }, None);
        add_flow(&mut reads, (Kind::Flow, Read::Plain(Vec::new())));
        reads.into_iter().map(|(k, _)| k).collect::<Vec<_>>()
    };
    assert_eq!(
        kinds(Role::Owner),
        [
            Kind::Watch,
            Kind::Flow,
            Kind::Mtg,
            Kind::Drops,
            Kind::Logins
        ]
    );
    assert_eq!(kinds(Role::Manager), [Kind::Flow, Kind::Mtg, Kind::Drops]);
}

/// 宛先が無ければ、読むものも文面も送る時刻も今と同じ。
#[test]
fn without_recipients_nothing_changes() {
    let t = ConsultingTesters::from_list(OWNER_MAIL);
    let cfg = Config::from_lookup(
        env(&[(OWNER, OWNER_MAIL), (ENABLED, "1"), (TOKEN, "xoxb-1")]),
        &t,
    )
    .unwrap()
    .unwrap();
    assert!(cfg.recipients.is_empty() && !cfg.recipients_broken && !cfg.dry_run);
    assert_eq!(cfg.time.to_string(), "08:45:00", "送る時刻は変わらない");

    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    // 宛先が無ければ、昔ながらの読み取り結果 (絞り込みなし) と同じものが出る。
    let want = vec![
        (
            Kind::Mtg,
            read_mtg(got.mtg.as_ref().unwrap(), day, &got.shared),
        ),
        (
            Kind::Drops,
            read_drops(got.drops.as_ref().unwrap(), day, now, &got.shared),
        ),
        (Kind::Logins, Read::Logins(got.logins.clone())),
    ];
    // オーナーには、先頭に「止まっているもの」(2-14) が足される (止まっているものが無い日は文面に出ない。
    // 文面が変わらないことは、下の owner_message_is_identical_with_and_without_the_new_path で確かめる)
    let mut owner_want = vec![(Kind::Watch, got.watch.clone())];
    owner_want.extend(want.iter().cloned());
    assert_eq!(
        got.reads(
            day,
            now,
            &Audience {
                role: Role::Owner,
                only: None
            },
            None
        ),
        owner_want
    );
    let kinds: Vec<Kind> = got
        .reads(day, now, &got.who(Role::Manager, MGR).unwrap(), None)
        .iter()
        .map(|(k, _)| *k)
        .collect();
    assert_eq!(
        kinds,
        [Kind::Mtg, Kind::Drops],
        "マネージャーには、ログインの欄と、止まっているものの欄は渡さない"
    );
}

/// 宛先 0 人のときの新しい送り方は、昔の送り方と同じ文面・同じ宛先。
#[tokio::test]
async fn owner_message_is_identical_with_and_without_the_new_path() {
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let (audit1, _) = start_sqlite_audit().await;
    let (api1, sent1) = slack(vec![accepted()]).await;
    let (audit2, _) = start_sqlite_audit().await;
    let (api2, sent2) = slack(vec![accepted()]).await;
    let reads = got.reads(
        day,
        now,
        &Audience {
            role: Role::Owner,
            only: None,
        },
        None,
    );
    assert_eq!(
        worker(&audit1, &api1, staff_all())
            .deliver(day, now, &reads)
            .await
            .unwrap(),
        store::SENT
    );
    assert_eq!(
        worker(&audit2, &api2, staff_all())
            .deliver_all(day, now, &got)
            .await
            .unwrap(),
        store::SENT
    );
    let (a, b) = (sent1.lock().unwrap(), sent2.lock().unwrap());
    assert_eq!(a.len(), 1);
    assert_eq!(a[0], b[0], "宛先も文面も同じ");
}

/// 設定の書き間違いは、広く送る側に倒さない (オーナーだけ)。
#[test]
fn broken_recipient_settings_fall_back_to_the_owner_alone() {
    let owner = OWNER_MAIL;
    for bad in [
        "cs-a@example.com",                             // 役割が無い
        "cs-a@example.com:owner",                       // 知らない役割
        "cs-a@example.com:cs,",                         // 空の項目
        "cs-a@example.com:cs,cs-b@example.com",         // 2 人目に役割が無い
        "not-a-mail:cs",                                // メールの形でない
        "a b@example.com:cs",                           // 途中に空白
        "a<b@example.com:cs",                           // Slack の文を壊す文字
        "a&b@example.com:cs",                           // 同上
        "cs-a@example.com:cs,CS-A@example.com:manager", // 同じ人が 2 回
        "owner@example.com:manager",                    // オーナー自身
    ] {
        assert!(parse_recipients(bad, owner).is_err(), "{bad}");
    }
    // 空・空白だけは「無し」。
    assert_eq!(parse_recipients("  ", owner).unwrap(), vec![]);
    assert_eq!(
        parse_recipients(
            " CS-A@example.com : cs , manager@example.com:MANAGER ",
            owner
        )
        .unwrap(),
        vec![
            Recipient {
                email: CS_A.into(),
                role: Role::Cs,
                can_view: false
            },
            Recipient {
                email: MGR.into(),
                role: Role::Manager,
                can_view: false
            }
        ]
    );
    // `_` の入ったメールは読める (宛先についての行で崩さない)。
    assert_eq!(
        parse_recipients("a_b@example.com:cs", owner).unwrap()[0].email,
        "a_b@example.com"
    );
    let text = compose(
        Role::Owner,
        &[(
            Kind::Recipients,
            Read::Plain(vec!["• a_b@example.com（cs）: 1 通届きます。".into()]),
        )],
        &Default::default(),
    )
    .0
    .unwrap();
    assert!(
        text.contains("*宛先について*") && text.contains("a_b@example.com（cs）"),
        "{text}"
    );
    // オーナー以外には出さない欄。
    assert_eq!(
        compose(
            Role::Cs,
            &[(
                Kind::Recipients,
                Read::Plain(vec!["• a_b@example.com（cs）".into()])
            )],
            &Default::default()
        )
        .0,
        None
    );

    let t = ConsultingTesters::from_list(OWNER_MAIL);
    let cfg = Config::from_lookup(
        env(&[
            (OWNER, OWNER_MAIL),
            (ENABLED, "1"),
            (TOKEN, "xoxb-1"),
            (RECIPIENTS, "cs-a@example.com:cs, 読み間違い"),
        ]),
        &t,
    )
    .unwrap()
    .unwrap();
    assert!(cfg.recipients.is_empty() && cfg.recipients_broken);
}

/// 書き間違いのときは、オーナーだけに 1 通 (そのことを 1 行で知らせる)。
#[tokio::test]
async fn broken_recipient_settings_send_to_the_owner_alone() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker(&audit, &api, staff_all());
    w.cfg.recipients_broken = true;
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "宛先には 1 通も出さない");
    assert_eq!(sent[0]["channel"], "U0TEST");
    let text = words(&sent[0]);
    assert!(
        text.contains("宛先について")
            && text.contains("が読めなかったため、オーナーだけに送っています"),
        "{text}"
    );
}

/// 担当には自分の案件だけ。ログインの欄は、どの設定でもオーナー以外に出さない。
#[test]
fn each_recipient_gets_only_their_own_deals_and_no_logins() {
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let before = store::Before::default();
    let text = |who: Audience| {
        compose(who.role, &got.reads(day, now, &who, None), &before)
            .0
            .unwrap_or_default()
    };
    let owner = text(Audience {
        role: Role::Owner,
        only: None,
    });
    let a = text(got.who(Role::Cs, CS_A).unwrap());
    let b = text(got.who(Role::Cs, CS_B).unwrap());
    let mgr = text(got.who(Role::Manager, MGR).unwrap());

    // オーナー: 全部と、ログインの欄。
    assert!(
        owner.contains("架空物流株式会社")
            && owner.contains("前からある会社")
            && owner.contains("媒体にログインできない会社")
            && owner.contains("いま 3 件"),
        "{owner}"
    );
    // 担当: 自分の案件だけ。ほかの人の案件も、ログインの欄も入らない。
    assert!(
        a.contains("架空物流株式会社")
            && !a.contains("前からある会社")
            && !a.contains("ログイン")
            && a.contains("いま 1 件"),
        "{a}"
    );
    assert!(
        b.contains("前からある会社")
            && !b.contains("架空物流株式会社")
            && !b.contains("ログイン")
            && b.contains("いま 1 件"),
        "{b}"
    );
    // マネージャー: 自分のユニットの人の案件だけ (D143)。別のユニットの分は件数にも入れない。
    assert!(
        mgr.contains("架空物流株式会社")
            && !mgr.contains("前からある会社")
            && !mgr.contains("ログイン")
            && mgr.contains("いま 1 件"),
        "{mgr}"
    );
    // 欄そのものの決まり (重ねて守る)。
    for role in [Role::Cs, Role::Manager] {
        assert!(!Kind::Logins.for_role(role) && !Kind::Recipients.for_role(role));
        assert!(Kind::Mtg.for_role(role) && Kind::Drops.for_role(role));
    }
    assert!(Kind::Logins.for_role(Role::Owner) && Kind::Recipients.for_role(Role::Owner));

    // 担当が分からない・一覧を読めないときは、決められない (送らない)。
    assert!(got.who(Role::Cs, "unknown@example.com").is_err());
    let mut unread = collected();
    unread.consultants = None;
    assert!(unread.who(Role::Cs, CS_A).is_err());
    assert!(unread.who(Role::Manager, MGR).is_err());
}

/// D143: ユニット長でない人・所属を読めない日は、自分の案件だけ。全員分には倒さない。
#[test]
fn a_manager_without_a_readable_unit_gets_only_their_own_deals() {
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut got = collected();
    let deals = |got: &Collected, mail: &str| {
        let mut v: Vec<String> = got
            .who(Role::Manager, mail)
            .unwrap()
            .only
            .expect("全員分にしない")
            .into_iter()
            .collect();
        v.sort();
        v
    };
    assert_eq!(deals(&got, MGR), ["11"]);
    // ユニット長でない人は、同じユニットの人の分も出さない。
    assert_eq!(deals(&got, CS_B), ["12"]);
    // 自分も案件を持つユニット長は、両方。
    got.owner_ids
        .as_mut()
        .unwrap()
        .push((MGR.to_string(), "2".to_string()));
    assert_eq!(deals(&got, MGR), ["11", "12"]);

    // 所属を読めない日: 自分の案件だけにし、そのことを書く。
    got.units = None;
    assert_eq!(deals(&got, MGR), ["12"]);
    let who = got.who(Role::Manager, MGR).unwrap();
    let mut reads = got.reads(day, now, &who, None);
    own_deals_only(&mut reads);
    let text = compose(Role::Manager, &reads, &store::Before::default())
        .0
        .unwrap();
    assert!(
        text.contains("ユニットの所属（自分の案件だけを出しています）は読めませんでした")
            && text.contains("前からある会社")
            && !text.contains("架空物流株式会社"),
        "{text}"
    );
}

/// 宛先 1 人につき 1 日 1 通。同じ日に 2 通目は出さない。
#[tokio::test]
async fn one_dm_a_day_for_every_recipient() {
    let (audit, conn) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let recipients = [(CS_A, Role::Cs), (MGR, Role::Manager)];
    let mut w = worker_with(&audit, &api, staff_all(), &recipients, false);
    assert!(w.open(day, now).await.unwrap());
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    {
        let sent = sent.lock().unwrap();
        let channels: Vec<&str> = sent
            .iter()
            .map(|b| b["channel"].as_str().unwrap())
            .collect();
        assert_eq!(channels, ["U0CSA", "U0MGR", "U0TEST"]);
        // 担当に届くのは自分の案件だけ。
        let a = words(&sent[0]);
        assert!(
            a.contains("架空物流株式会社") && !a.contains("前からある会社"),
            "{a}"
        );
        let mgr = words(&sent[1]);
        assert!(
            mgr.contains("架空物流株式会社") && !mgr.contains("前からある会社"),
            "{mgr}"
        );
        let owner = words(&sent[2]);
        assert!(owner.contains("媒体にログインできない会社"), "{owner}");
    }

    // 再起動しても (別の印でも)、同じ日はもう送らない。
    let mut again = worker_with(&audit, &api, staff_all(), &recipients, false);
    assert!(!again.open(day, now).await.unwrap());
    assert_eq!(again.deliver_all(day, now, &got).await.unwrap(), TAKEN);
    assert_eq!(sent.lock().unwrap().len(), 3);

    // 記録は宛先 1 人につき 1 行。
    let c = conn.lock().unwrap();
    let mut q = c
        .prepare("SELECT recipient,status FROM notice_dm_sends ORDER BY recipient")
        .unwrap();
    let rows: Vec<(String, String)> = q
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        vec![
            (CS_A.to_string(), "sent".to_string()),
            (MGR.to_string(), "sent".to_string()),
            (OWNER_MAIL.to_string(), "sent".to_string()),
        ]
    );
}

/// 試しのときは、宛先には送らず、件数と案件の数だけをオーナーに 1 通で知らせる。
#[tokio::test]
async fn dry_run_shows_the_preview_to_the_owner_alone() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker_with(
        &audit,
        &api,
        staff_all(),
        &[(CS_A, Role::Cs), (MGR, Role::Manager)],
        true,
    );
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    // 見本の欄だけを見る (オーナーの自分の欄には会社名が入る)。
    let about = {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "宛先には送らない");
        assert_eq!(sent[0]["channel"], "U0TEST");
        sent[0]["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["text"]["text"].as_str().unwrap().to_string())
            .find(|t| t.contains("宛先について"))
            .expect("宛先についての欄がある")
    };
    for want in [
        "試し",
        "cs-a@example.com（cs）",
        "manager@example.com（manager）",
        "今日の MTG 1 件・うち弊社の作業が残る会社 1 件",
        "応募が急に減った案件 1 件",
        "1 通届きます",
    ] {
        assert!(about.contains(want), "{want}\n{about}");
    }
    for ng in ["架空物流株式会社", "前からある会社", "株式会社新規"] {
        assert!(!about.contains(ng), "{ng}\n{about}");
    }
    // 宛先の記録は残さない (あとで本当に送り始める日に、1 通目が消えないように)。
    assert!(store::row(&audit, day, CS_A).await.unwrap().is_none());
    assert!(store::row(&audit, day, MGR).await.unwrap().is_none());
}

/// 担当が見つからない人には送らず、オーナーに知らせる。
#[tokio::test]
async fn unknown_recipient_is_not_sent_and_told_to_the_owner() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker_with(
        &audit,
        &api,
        staff_all(),
        &[("unknown@example.com", Role::Cs)],
        false,
    );
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    let text = {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["channel"], "U0TEST");
        words(&sent[0])
    };
    assert!(
        text.contains("unknown@example.com（cs）: 担当が見つからないため、送っていません。"),
        "{text}"
    );
    assert!(store::row(&audit, day, "unknown@example.com")
        .await
        .unwrap()
        .is_none());
}

// ───────── PR #758 のレビューで直した点 (2026-12-30) ─────────

/// 必ず直す 1: 送ったのに記録だけできなかったときは、送り直さない (記録だけをやり直す)。
/// 直す前は、1 分後の回が「自分の行で、まだ送っていない」とみなして送り直していた。
#[tokio::test]
async fn a_failed_record_is_retried_without_sending_again() {
    let (audit, conn) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let recipients = [(CS_A, Role::Cs), (MGR, Role::Manager)];
    // 監査 DB の調子が悪い朝 (結果を書く UPDATE だけが失敗する)。
    conn.lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_update BEFORE UPDATE ON notice_dm_sends \
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
    let mut w = worker_with(&audit, &api, staff_all(), &recipients, false);
    let _ = w.deliver_all(day, now, &got).await;
    assert_eq!(sent.lock().unwrap().len(), 3, "1 回目は 3 通");

    // 1 分後の回。記録がまだ直っていなくても、送り直さない。
    let _ = w.deliver_all(day, now, &got).await;
    assert_eq!(
        sent.lock().unwrap().len(),
        3,
        "2 回目は 0 通 (送り直さない)"
    );
    assert!(!w.open(day, now).await.unwrap(), "送り直さないので済み");

    // 記録が直ったら、記録だけをやり直す。
    conn.lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_update;")
        .unwrap();
    w.settle_pending(day).await;
    assert_eq!(sent.lock().unwrap().len(), 3);
    for to in [CS_A, MGR, OWNER_MAIL] {
        assert_eq!(
            store::row(&audit, day, to).await.unwrap().unwrap().status,
            store::SENT,
            "{to}"
        );
    }
}

/// 必ず直す 2: 試しの設定は、空・`0` だけ本物、`1` が試し。ほかの値は宛先 0 人で、オーナーに 1 行。
#[test]
fn only_empty_zero_and_one_are_accepted_for_the_dry_run() {
    let t = ConsultingTesters::from_list(OWNER_MAIL);
    let base = [
        (OWNER, OWNER_MAIL),
        (ENABLED, "1"),
        (TOKEN, "xoxb-1"),
        (RECIPIENTS, "cs-a@example.com:cs"),
    ];
    let cfg = |v: Option<&str>| {
        let mut all = base.to_vec();
        if let Some(v) = v {
            all.push((DRY_RUN, v));
        }
        Config::from_lookup(env(&all), &t).unwrap().unwrap()
    };
    for v in [None, Some("0")] {
        let c = cfg(v);
        assert!(
            !c.dry_run && !c.dry_run_broken && c.recipients.len() == 1,
            "{v:?}"
        );
    }
    for v in ["1", " 1 "] {
        let c = cfg(Some(v));
        assert!(
            c.dry_run && !c.dry_run_broken && c.recipients.len() == 1,
            "{v}"
        );
    }
    // 試しのつもりが本物になりうる値は、宛先を 0 人に倒す。
    for v in ["true", "TRUE", "on", "yes", "2", "1 1"] {
        let c = cfg(Some(v));
        assert!(
            !c.dry_run && c.dry_run_broken && c.recipients.is_empty(),
            "{v}"
        );
    }
}

/// 必ず直す 2: 試しでない値では、宛先に 1 通も出さない。
#[tokio::test]
async fn a_broken_dry_run_setting_sends_to_the_owner_alone() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    w.cfg.dry_run_broken = true;
    w.cfg.recipients.clear();
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "宛先には 1 通も出さない");
    assert_eq!(sent[0]["channel"], "U0TEST");
    assert!(
        words(&sent[0]).contains("が 1 でも 0 でもなかったため、宛先には送っていません"),
        "{}",
        words(&sent[0])
    );
}

/// 必ず直す 3: 担当の Zoom の予定が読めなかった日は、名前を落とした行で知らせる
/// (消すと、その担当は「今日は MTG が無い」と読む)。
#[test]
fn a_nameless_zoom_gap_stays_for_the_consultant() {
    let mut got = collected();
    if let Ok(a) = &mut got.mtg {
        a.gaps = vec![Gap {
            what: "Zoom の予定（担当A）".into(),
            plans: true,
        }];
    }
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let who = got.who(Role::Cs, CS_A).unwrap();
    let text = compose(
        Role::Cs,
        &got.reads(day, now, &who, None),
        &store::Before::default(),
    )
    .0
    .unwrap_or_default();
    assert!(
        text.contains("Zoom の予定の一部は読めませんでした"),
        "{text}"
    );
    assert!(!text.contains("Zoom の予定（担当A）"), "{text}");

    // ほかに予定が無い日は、1 通も届かないままにならない (0 件とは書かない)。
    let mut none = collected();
    if let Ok(a) = &mut none.mtg {
        a.cards.retain(|c| c.deal_id != "11");
        a.gaps = vec![Gap {
            what: "Zoom の予定（担当A）".into(),
            plans: true,
        }];
    }
    if let Ok(r) = &mut none.drops {
        r.open[0].items.retain(|i| i.deal_id != "11");
    }
    let who = none.who(Role::Cs, CS_A).unwrap();
    let text = compose(
        Role::Cs,
        &none.reads(day, now, &who, None),
        &store::Before::default(),
    )
    .0
    .expect("読めなかった日は、何も届かなくなってはならない");
    assert!(
        text.contains("Zoom の予定の一部は読めませんでした")
            && text.contains("無いとは言い切れません"),
        "{text}"
    );
}

/// 後でよい 1・4: 試しの宛先と担当が見つからない人は `open` で見ない。
/// 担当の一覧を読めなかっただけの人は、次の回でやり直す。
#[tokio::test]
async fn open_ignores_dry_run_and_unresolved_recipients() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, _) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));

    let mut dry = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], true);
    dry.deliver_all(day, now, &got).await.unwrap();
    assert!(!dry.open(day, now).await.unwrap(), "試しの宛先は済み");

    let mut unknown = worker_with(
        &audit,
        &api,
        staff_all(),
        &[("unknown@example.com", Role::Cs)],
        false,
    );
    unknown.deliver_all(day, now, &got).await.unwrap();
    assert!(
        !unknown.open(day, now).await.unwrap(),
        "担当が見つからない人は済み"
    );

    let mut unread = collected();
    unread.consultants = None;
    let mut retry = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    assert_eq!(
        retry.deliver_all(day, now, &unread).await,
        Err(LATER.to_string())
    );
    assert!(
        retry.open(day, now).await.unwrap(),
        "担当の一覧が読めるまでやり直す"
    );
}

/// 後でよい 2: 担当の一覧は、オーナーのほかに宛先があるときだけ読む (マネージャーも担当で絞る。D143)。
#[test]
fn owners_are_read_only_when_there_are_recipients() {
    let of = |email: &str, role: Role| Recipient {
        email: email.into(),
        role,
        can_view: true,
    };
    assert!(!needs_consultants(&[]));
    assert!(needs_consultants(&[of(MGR, Role::Manager)]));
    assert!(needs_consultants(&[of(CS_A, Role::Cs)]));
    assert!(needs_consultants(&[
        of(MGR, Role::Manager),
        of(CS_A, Role::Cs)
    ]));
}

/// 後でよい 6: 同じメールの古い (使われていない) 担当者の記録が混ざっていても、案件を持っている方を使う。
#[test]
fn an_unused_duplicate_owner_does_not_block_the_recipient() {
    let mut got = collected();
    got.owner_ids = Some(vec![
        (CS_A.to_string(), "9".to_string()),
        (CS_A.to_string(), "1".to_string()),
    ]);
    let who = got.who(Role::Cs, CS_A).unwrap();
    let text = compose(
        Role::Cs,
        &got.reads(d(DAY), jst("2026-12-25T08:45"), &who, None),
        &store::Before::default(),
    )
    .0
    .unwrap_or_default();
    assert!(text.contains("架空物流株式会社"), "{text}");

    // どちらも案件を持っていなければ、決められない (送らない)。
    let mut none = collected();
    none.owner_ids = Some(vec![
        (CS_A.to_string(), "8".to_string()),
        (CS_A.to_string(), "9".to_string()),
    ]);
    assert!(none.who(Role::Cs, CS_A).is_err());
}

/// 後でよい 7: 担当のリンクは `owner=me` (自分の担当だけを開く)。
#[test]
fn consultant_links_open_their_own_page() {
    let got = collected();
    let who = got.who(Role::Cs, CS_A).unwrap();
    let text = compose(
        Role::Cs,
        &got.reads(d(DAY), jst("2026-12-25T08:45"), &who, None),
        &store::Before::default(),
    )
    .0
    .unwrap();
    assert!(text.contains("owner=me"), "{text}");
    assert!(!text.contains("owner=all"), "{text}");
}

/// 後でよい 7: 画面を見られない人には送らず、オーナーに 1 行。
#[tokio::test]
async fn recipients_who_cannot_see_the_screens_are_not_sent() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    w.cfg.recipients[0].can_view = false;
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "宛先には 1 通も出さない");
        assert_eq!(sent[0]["channel"], "U0TEST");
        let text = words(&sent[0]);
        assert!(
            text.contains("画面を見られる人の一覧に無いため、送っていません"),
            "{text}"
        );
    }
    assert!(!w.open(day, now).await.unwrap(), "送らない宛先は済み");
}

/// 後でよい 5: 送る時間が終わっても送れなかった宛先は、記録に残す (次の知らせで本人に知らせる)。
#[tokio::test]
async fn recipients_who_were_never_sent_are_recorded_after_the_window() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, _) = slack(vec![accepted()]).await;
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    // 送る時間に動いていた起動。
    w.in_window = Some(day);
    w.record_missed(day, now).await;
    assert_eq!(
        store::row(&audit, day, CS_A).await.unwrap().unwrap().status,
        store::FAILED
    );
    // 試しのときは残さない (あとで本当に送り始める日に、1 通目が消えないように)。
    let mut dry = worker_with(&audit, &api, staff_all(), &[(MGR, Role::Manager)], true);
    dry.record_missed(day, now).await;
    assert!(store::row(&audit, day, MGR).await.unwrap().is_none());
}

// ───────── PR #758 の 2 回目のレビューで直した点 (2026-12-30) ─────────

/// 宛先の表を読むのが遅い偽のシート (読み終わるまでに `0` かかる)。
struct SlowStaff(Duration, Vec<(&'static str, &'static str)>);
impl SheetSource for SlowStaff {
    fn table<'a>(
        &'a self,
        tab: &'a str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<slack_bot::Table>> + Send + 'a>> {
        Box::pin(async move {
            tokio::time::sleep(self.0).await;
            Staff(self.1.clone()).table(tab).await
        })
    }
}

/// 応答の前に待つ偽の Slack (送られた本文は受け取った時点で数える)。
async fn slow_slack(wait: Duration) -> (String, Sent) {
    let sent: Sent = Default::default();
    async fn handle(
        AxState((sent, wait)): AxState<(Sent, Duration)>,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        sent.lock().unwrap().push(body);
        tokio::time::sleep(wait).await;
        Json(json!({"ok": true, "ts": "1.2"}))
    }
    let app = Router::new()
        .route("/chat.postMessage", post(handle))
        .with_state((sent.clone(), wait));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, sent)
}

fn note_of(conn: &SharedConn, to: &str) -> (String, String) {
    conn.lock()
        .unwrap()
        .query_row(
            "SELECT status,note FROM notice_dm_sends WHERE recipient=?1",
            [to],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

/// 必ず直す 2: 宛先の表を読むのが遅く、行を取る前に時間切れになったときは、
/// 「送れなかった」と記録に残し、オーナーに知らせる (次の回で「済み」と見なして黙らない)。
/// 直す前は、行も残らず、オーナーの知らせにも出ず、その日は二度と送らなかった。
#[tokio::test]
async fn a_slow_staff_table_is_recorded_and_told_to_the_owner() {
    let (audit, conn) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    w.sheet = Arc::new(SlowStaff(Duration::from_millis(300), staff_all()));
    w.per_recipient = Duration::from_millis(50);
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    {
        let sent = sent.lock().unwrap();
        // 宛先には送っていない。オーナーには届く (オーナーの分には上限を付けない)。
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["channel"], "U0TEST");
        let text = words(&sent[0]);
        assert!(
            text.contains(&format!(
                "{CS_A}（cs）: 宛先の表などを時間内に読めなかったため、今日の知らせは送れませんでした。"
            )),
            "{text}"
        );
    }
    // 記録に残る (届いていない日として、次の知らせで本人に知らせられる)。
    assert_eq!(
        note_of(&conn, CS_A),
        ("failed".to_string(), "timeout_before_send".to_string())
    );
    // 同じ日は、もう送らない。
    assert!(!w.open(day, now).await.unwrap());
}

/// 必ず直す 2 (続き): Slack へ送っている間に時間切れになったときは、届いたか分からないと記録に残し、
/// オーナーに知らせる。送り直さない。
/// 直す前は、行が「送りかけ」のまま残り、オーナーの知らせにも出なかった。
#[tokio::test]
async fn a_slow_slack_is_recorded_as_unknown_and_told_to_the_owner() {
    let (audit, conn) = start_sqlite_audit().await;
    let (api, sent) = slow_slack(Duration::from_millis(300)).await;
    let got = collected();
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    w.per_recipient = Duration::from_millis(100);
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    {
        let sent = sent.lock().unwrap();
        assert_eq!(
            sent.len(),
            2,
            "宛先に 1 通 (届いたか分からない)、オーナーに 1 通"
        );
        assert_eq!(sent[1]["channel"], "U0TEST");
        let text = words(&sent[1]);
        assert!(
            text.contains(&format!(
                "{CS_A}（cs）: 今日の知らせは、届いたか確かめられませんでした。"
            )),
            "{text}"
        );
    }
    assert_eq!(
        note_of(&conn, CS_A),
        ("unknown".to_string(), "timeout".to_string())
    );
    // 送り直さない。
    assert!(!w.open(day, now).await.unwrap());
    let _ = w.deliver_all(day, now, &got).await;
    assert_eq!(sent.lock().unwrap().len(), 2);
}

// ───────── 読めなかった宛先の送り直し・ユニット長・リンクの先 (2026-12-31) ─────────

fn channels(sent: &Sent) -> Vec<String> {
    let sent = sent.lock().unwrap();
    sent.iter()
        .map(|b| b["channel"].as_str().unwrap().to_string())
        .collect()
}

/// 担当の一覧を読めない回は、オーナーにだけ送って待ち、読めた回に、残りの宛先だけに 1 通ずつ送る。
/// 直す前は、オーナーに送れた時点でその日が済みになり、宛先には 1 通も届かなかった。
#[tokio::test]
async fn unread_owners_are_retried_for_the_recipients_only_and_never_twice() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let recipients = [(CS_A, Role::Cs), (MGR, Role::Manager)];
    let mut w = worker_with(&audit, &api, staff_all(), &recipients, false);
    let mut unread = collected();
    unread.consultants = None;

    assert!(w.open(day, now).await.unwrap());
    w.round(day, now, unread).await;
    assert_eq!(channels(&sent), ["U0TEST"]);
    assert_eq!(w.done, None, "その日を済みにしない");
    {
        let sent = sent.lock().unwrap();
        let text = words(&sent[0]);
        for to in ["cs-a@example.com（cs）", "manager@example.com（manager）"] {
            let want = format!(
                "{to}: 担当の一覧を読めなかったため、まだ送っていません。10:00 まで送り直し"
            );
            assert!(text.contains(&want), "{text}");
        }
    }

    // まだ読めない回。オーナーに 2 通目を送らない。
    let (_, held) = w.held.take().expect("読んだものを次の回に使う");
    assert!(w.open(day, now).await.unwrap());
    w.round(day, now, held).await;
    assert_eq!(channels(&sent), ["U0TEST"]);

    // 読めた回。ほかの起動が同時に送り直しても、1 人 1 通。
    let (_, mut held) = w.held.take().unwrap();
    held.consultants = collected().consultants;
    let mut other = worker_with(&audit, &api, staff_all(), &recipients, false);
    assert!(w.open(day, now).await.unwrap() && other.open(day, now).await.unwrap());
    w.round(day, now, held).await;
    assert_eq!(channels(&sent), ["U0TEST", "U0CSA", "U0MGR"]);
    assert_eq!(w.done, Some(day));
    assert!(w.held.is_none());
    other.round(day, now, collected()).await;
    assert_eq!(channels(&sent).len(), 3);

    // 再起動しても、もう送らない。
    let mut again = worker_with(&audit, &api, staff_all(), &recipients, false);
    assert!(!again.open(day, now).await.unwrap());
    w.round(day, now, collected()).await;
    assert_eq!(channels(&sent).len(), 3);
}

/// オーナーに送った後で再起動しても、残りの宛先だけに送る。
#[tokio::test]
async fn a_restart_sends_only_to_the_recipients_left() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let recipients = [(CS_A, Role::Cs)];
    let mut unread = collected();
    unread.owner_ids = None;
    let mut w = worker_with(&audit, &api, staff_all(), &recipients, false);
    w.round(day, now, unread).await;
    let mut next = worker_with(&audit, &api, staff_all(), &recipients, false);
    assert!(next.open(day, now).await.unwrap());
    next.round(day, now, collected()).await;
    assert_eq!(channels(&sent), ["U0TEST", "U0CSA"]);
    assert!(!next.open(day, now).await.unwrap());
}

/// 所属を後の回で読めそうな間は、マネージャーだけ待つ。待っても読めなければ、本人の案件だけを送る。
#[tokio::test]
async fn a_manager_waits_for_the_unit_and_then_gets_their_own_deals() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let recipients = [(CS_A, Role::Cs), (MGR, Role::Manager)];
    let mut w = worker_with(&audit, &api, staff_all(), &recipients, false);
    let mut got = collected();
    got.units = None;
    got.units_later = true;
    w.round(day, now, got).await;
    assert_eq!(channels(&sent), ["U0CSA", "U0TEST"]);
    let (_, mut held) = w.held.take().unwrap();
    held.units_later = false;
    w.round(day, now, held).await;
    assert_eq!(channels(&sent), ["U0CSA", "U0TEST", "U0MGR"]);
    let sent = sent.lock().unwrap();
    assert!(
        words(&sent[2]).contains("自分の案件だけを出しています"),
        "{}",
        words(&sent[2])
    );
}

/// 送る時間が終わっても送れなかった人は、次のオーナーの知らせに 1 回だけ書く。
#[tokio::test]
async fn recipients_given_up_are_told_in_the_next_owner_message_once() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let recipients = [(CS_A, Role::Cs), (CS_B, Role::Cs)];
    let mut w = worker_with(&audit, &api, staff_all(), &recipients, false);
    let mut unread = collected();
    unread.consultants = None;
    let end = jst("2026-12-25T10:00");
    assert_eq!(phase(end, w.cfg.time).1, Phase::Missed, "10 時で打ち切る");
    w.round(d(DAY), jst("2026-12-25T08:45"), unread).await;
    w.record_missed(d(DAY), end).await;
    assert_eq!(channels(&sent), ["U0TEST"]);

    let line = format!("⚠ 12/25 の知らせは、送れませんでした: {CS_A}・{CS_B}");
    for (day, told) in [("2026-12-28", true), ("2026-12-29", false)] {
        let now = jst(&format!("{day}T08:45"));
        w.round(d(day), now, collected()).await;
        let sent = sent.lock().unwrap();
        let last = sent.last().unwrap();
        assert_eq!(last["channel"], "U0TEST");
        assert_eq!(words(last).contains(&line), told, "{day} {}", words(last));
    }
}

/// オーナーに送った後の回で届かなかった人は、理由によらず、次の平日の知らせの先頭に 1 回だけ書く。
/// 直す前は、Slack に断られた・ID が決まらない・時間切れ・届いたか分からない人が、どこにも出なかった。
#[tokio::test]
async fn recipients_failed_after_the_owner_message_lead_the_next_one() {
    let refused = || (200, json!({"ok": false, "error": "channel_not_found"}));
    let no_id = || vec![(OWNER_MAIL, "U0TEST"), (MGR, "U0MGR")];
    // (名前, Slack の答え, 宛先の表, 表の遅さ, 担当の一覧に本人がいるか, 届いたか分からないか)
    let cases = [
        (
            "断られた",
            vec![accepted(), refused(), refused(), refused(), accepted()],
            staff_all(),
            0,
            true,
            false,
        ),
        ("ID が無い", vec![accepted()], no_id(), 0, true, false),
        ("時間切れ", vec![accepted()], staff_all(), 300, true, false),
        (
            "分からない",
            vec![accepted(), (500, json!({})), accepted()],
            staff_all(),
            0,
            true,
            true,
        ),
        ("担当に無い", vec![accepted()], staff_all(), 0, false, false),
    ];
    for (name, answers, staff, slow, known, unknown) in cases {
        let (audit, _) = start_sqlite_audit().await;
        let (api, sent) = slack(answers).await;
        let mut w = worker_with(&audit, &api, staff.clone(), &[(CS_A, Role::Cs)], false);
        let day = d(DAY);
        let mut unread = collected();
        unread.consultants = None;
        w.round(day, jst("2026-12-25T08:45"), unread).await;
        assert_eq!(channels(&sent), ["U0TEST"], "{name}");
        let (_, mut held) = w.held.take().unwrap();
        held.consultants = collected().consultants;
        if !known {
            held.owner_ids = Some(Vec::new());
        }
        if slow > 0 {
            w.sheet = Arc::new(SlowStaff(Duration::from_millis(slow), staff.clone()));
            w.per_recipient = Duration::from_millis(50);
        }
        w.round(day, jst("2026-12-25T08:46"), held).await;
        assert_eq!(w.done, Some(day), "{name}");
        let owner = || channels(&sent).iter().filter(|c| *c == "U0TEST").count();
        assert_eq!(owner(), 1, "{name}: オーナーに 2 通目は送らない");
        // 管理者の表。
        let missed = w
            .undelivered(d("2026-12-26"), jst("2026-12-25T13:00"))
            .await
            .unwrap();
        let what = if unknown {
            "届いたか分からない"
        } else {
            "送れなかった"
        };
        assert_eq!(
            missed_note(missed),
            (1, format!("12/25 に{what}: {CS_A}")),
            "{name}"
        );

        // 次の平日 (再起動しても、宛先から外しても) と、その次の日。
        let mut next = worker_with(&audit, &api, staff, &[], false);
        let what = if unknown {
            "届いたか確かめられませんでした"
        } else {
            "送れませんでした"
        };
        let line = format!("⚠ 12/25 の知らせは、{what}: {CS_A}");
        for (day, told) in [("2026-12-28", true), ("2026-12-29", false)] {
            next.round(d(day), jst(&format!("{day}T08:45")), collected())
                .await;
            let sent = sent.lock().unwrap();
            let last = words(sent.last().unwrap());
            assert_eq!(last.contains(&line), told, "{name} {day} {last}");
            if told {
                let first = last.find("知らせが届かなかった人").unwrap();
                assert!(first < last.find("今日の MTG").unwrap(), "{name} {last}");
            }
        }
        let missed = next
            .undelivered(d("2026-12-30"), jst("2026-12-29T13:00"))
            .await
            .unwrap();
        assert_eq!(missed_note(missed), (0, String::new()), "{name}");
    }
}

/// その日の知らせに書いた人は、次の日に重ねて書かない。管理者の表には、次の知らせが届くまで出す。
#[tokio::test]
async fn failures_told_on_the_day_are_not_repeated() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let mut w = worker_with(&audit, &api, me(), &[(CS_A, Role::Cs)], false);
    w.round(d(DAY), jst("2026-12-25T08:45"), collected()).await;
    let missed = w
        .undelivered(d("2026-12-26"), jst("2026-12-25T13:00"))
        .await
        .unwrap();
    assert_eq!((missed.len(), missed[0].told), (1, true));
    w.round(d("2026-12-28"), jst("2026-12-28T08:45"), collected())
        .await;
    let sent = sent.lock().unwrap();
    assert!(words(&sent[0]).contains(&format!("{CS_A}（cs）: 今日の知らせは送れませんでした")));
    assert!(
        !words(&sent[1]).contains("12/25 の知らせは"),
        "{}",
        words(&sent[1])
    );
}

/// 宛先の行を作れないまま終わった人 (10 時の記録の失敗・停止・宛先から外した) も、次の知らせと表に出す。
/// 直す前は、オーナーの行に「まだ送っていない」と残っていても、どこにも出なかった。
#[tokio::test]
async fn recipients_without_a_row_are_told_in_the_next_message() {
    let day = d(DAY);
    // (名前, 次の平日の宛先, 宛先の設定が読めないか, 知らせの文, 表の文)
    let failed = ("送れませんでした", "12/25 に送れなかった");
    let removed = (
        "送る前に宛先から外したため、送っていません",
        "12/25 は送る前に宛先から外したため、送っていない",
    );
    let cases = [
        ("行が無い", vec![(CS_A, Role::Cs)], false, failed),
        ("外した", vec![], false, removed),
        ("設定が読めない", vec![], true, failed),
    ];
    for (name, recipients, broken, (told, table)) in cases {
        let (audit, _) = start_sqlite_audit().await;
        let (api, sent) = slack(vec![accepted()]).await;
        let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
        let mut unread = collected();
        unread.consultants = None;
        w.round(day, jst("2026-12-25T08:45"), unread).await;
        // まだ送り直している間は入れない。10 時を過ぎたら、行が無くても入れる。
        let table_at = |at: &str| {
            let (audit, api) = (audit.clone(), api.clone());
            let (recipients, at) = (recipients.clone(), jst(at));
            async move {
                let mut w = worker_with(&audit, &api, staff_all(), &recipients, false);
                w.cfg.recipients_broken = broken;
                missed_note(w.undelivered(d("2026-12-26"), at).await.unwrap())
            }
        };
        let early = table_at("2026-12-25T09:59").await;
        assert_eq!(early.0, u32::from(name == "外した"), "{name}");
        let late = table_at("2026-12-25T10:00").await;
        assert_eq!(late, (1, format!("{table}: {CS_A}")), "{name}");

        // 10 時の記録が無いまま、次の平日になった。
        let mut next = worker_with(&audit, &api, staff_all(), &recipients, false);
        next.cfg.recipients_broken = broken;
        let line = format!("⚠ 12/25 の知らせは、{told}: {CS_A}");
        for (day, shown) in [("2026-12-28", true), ("2026-12-29", false)] {
            next.round(d(day), jst(&format!("{day}T08:45")), collected())
                .await;
            let sent = sent.lock().unwrap();
            let last = words(sent.last().unwrap());
            assert_eq!(last.contains(&line), shown, "{name} {day} {last}");
        }
    }
}

/// 最初の回で送らないと決めた人は、行が無くても管理者の表に出す。その日の知らせに書いたので、次の日には重ねない。
#[tokio::test]
async fn recipients_skipped_on_the_day_are_in_the_table_too() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    w.cfg.recipients[0].can_view = false;
    w.round(d(DAY), jst("2026-12-25T08:45"), collected()).await;
    let at = jst("2026-12-25T08:46");
    let missed = w.undelivered(d("2026-12-26"), at).await.unwrap();
    let want = (1, format!("12/25 に送れなかった: {CS_A}"));
    assert_eq!(missed_note(missed), want);
    w.round(d("2026-12-28"), jst("2026-12-28T08:45"), collected())
        .await;
    let sent = sent.lock().unwrap();
    assert!(!words(sent.last().unwrap()).contains("12/25 の知らせは"));
}

/// 昼に足した宛先は「送れなかった」としない。朝の宛先は、昼に再起動しても残す。
#[tokio::test]
async fn recipients_added_after_the_window_are_not_recorded_as_missed() {
    let (audit, _) = start_sqlite_audit().await;
    let (api, _) = slack(vec![accepted()]).await;
    let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    let mut unread = collected();
    unread.consultants = None;
    w.round(d(DAY), jst("2026-12-25T08:45"), unread).await;
    let added = [(CS_A, Role::Cs), (CS_B, Role::Cs)];
    let mut noon = worker_with(&audit, &api, staff_all(), &added, false);
    noon.record_missed(d(DAY), jst("2026-12-25T13:00")).await;
    let missed = noon
        .undelivered(d("2026-12-26"), jst("2026-12-25T13:00"))
        .await
        .unwrap();
    let to: Vec<_> = missed.iter().map(|m| m.to.as_str()).collect();
    assert_eq!(to, [CS_A]);
}

/// ユニット長として確かめられていないマネージャーがいれば、オーナーの知らせに 1 行出す。
#[tokio::test]
async fn an_unconfirmed_manager_is_told_to_the_owner() {
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let text = |units: Option<crate::flow::units::Units>, dry: bool| async move {
        let (audit, _) = start_sqlite_audit().await;
        let (api, sent) = slack(vec![accepted()]).await;
        let mut got = collected();
        got.units = units;
        let mut w = worker_with(&audit, &api, staff_all(), &[(MGR, Role::Manager)], dry);
        w.round(day, now, got).await;
        let sent = sent.lock().unwrap();
        words(sent.last().unwrap())
    };
    let units =
        |lead: &str| crate::flow::units::Units::for_test(&[(CS_A, "A")], &[("A", lead)], &[]);
    let want = "manager@example.com（manager）: ユニット長として確かめられていないため、本人の案件だけを出しています";
    for dry in [false, true] {
        let got = text(Some(units(CS_B)), dry).await;
        assert!(got.contains(want), "{got}");
        let got = text(Some(units(MGR)), dry).await;
        assert!(!got.contains("本人の案件だけ"), "{got}");
        let got = text(None, dry).await;
        assert!(
            got.contains("ユニットの所属を読めないため、本人の案件だけ"),
            "{got}"
        );
    }
}

/// マネージャーの MTG の欄は件数だけ。約束の文・発言の引用・電話の要約は載せない (D146)。
#[test]
fn manager_mtg_lines_have_counts_only() {
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut got = collected();
    got.units = Some(crate::flow::units::Units::for_test(
        &[(CS_A, "A"), (CS_B, "A")],
        &[("A", MGR)],
        &[],
    ));
    for card in &mut got.mtg.as_mut().unwrap().cards {
        for i in &mut card.items {
            i.quote = Some("架空の発言".into());
            i.basis = Some("架空の要約".into());
        }
    }
    let who = got.who(Role::Manager, MGR).unwrap();
    let reads = got.reads_for(day, now, &who, MGR);
    let text = compose(Role::Manager, &reads, &store::Before::default())
        .0
        .unwrap();
    assert!(text.contains("弊社の作業 1 件"), "{text}");
    for hidden in ["写真を 3 枚送る", "へ連絡する", "架空の発言", "架空の要約"]
    {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
}

/// マネージャーのリンクは、自分のユニットの担当の分だけの画面を開く。オーナーは今と同じ全員分。
#[test]
fn manager_links_open_only_their_unit() {
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let text = |got: &Collected, role: Role, mail: &str| {
        let who = got.who(role, mail).unwrap();
        compose(
            role,
            &got.reads_for(day, now, &who, mail),
            &store::Before::default(),
        )
        .0
        .unwrap()
    };
    let mut got = collected();
    let one = text(&got, Role::Manager, MGR);
    assert!(
        one.contains("/app/mtg-reminder?owner=1&") && one.contains("/app/proactive?owner=1|"),
        "{one}"
    );
    got.units = Some(crate::flow::units::Units::for_test(
        &[(CS_A, "A"), (CS_B, "A")],
        &[("A", MGR)],
        &[],
    ));
    let two = text(&got, Role::Manager, MGR);
    assert!(
        two.contains("/app/mtg-reminder?owner=1,2&") && two.contains("/app/proactive?owner=1,2|"),
        "{two}"
    );
    for t in [one, two] {
        assert!(
            !t.contains("owner=all") && !t.contains("/app/proactive|"),
            "{t}"
        );
    }
    let owner = text(&got, Role::Owner, OWNER_MAIL);
    assert!(
        owner.contains("owner=all") && owner.contains("/app/proactive|"),
        "{owner}"
    );
    // 案件を持つ人がいないユニットは、自分の画面。月曜の見直しのリンクも同じ範囲。
    let none = Audience {
        role: Role::Manager,
        only: Some(HashSet::new()),
    };
    assert_eq!(got.scope_of(&none), "me");
    let weekly = Read::Daily {
        items: vec![],
        about: String::new(),
        gaps: vec![],
        notes: vec![],
        rest: vec!["</app/job-copy?view=weekly&owner=all|開く>".into()],
        uncertain: false,
        path: "/app/flow".into(),
        weekly: BTreeMap::new(),
    };
    let Read::Daily { rest, path, .. } = scoped_links(weekly, "1,2") else {
        panic!()
    };
    assert_eq!(rest, ["</app/job-copy?view=weekly&owner=1,2|開く>"]);
    assert_eq!(path, "/app/flow");
}

// ───────── 土台の止まりの見張り (2-14) ─────────

fn watch_answer(rows: Vec<crate::flow::watch::WatchRow>) -> crate::flow::watch::WatchResponse {
    crate::flow::watch::WatchResponse {
        checked_at: "2026-12-25T08:15:00+09:00".into(),
        rows,
        actions_minutes: None,
        github_read_at: None,
        hidden_owner_only: 0,
    }
}

fn watch_row(
    source: &str,
    name: &str,
    state: crate::flow::watch::WatchState,
    last_at: Option<&str>,
    days: Option<u32>,
    note: &str,
) -> crate::flow::watch::WatchRow {
    crate::flow::watch::WatchRow {
        source: source.into(),
        name: name.into(),
        state,
        last_at: last_at.map(String::from),
        stopped_days: days,
        note: note.into(),
    }
}

/// 止まっているものは、オーナーの知らせの先頭に出る。担当・マネージャーには出ない。
#[tokio::test]
async fn stopped_foundations_lead_the_owner_message_only() {
    use crate::flow::watch::WatchState;
    let (audit, _) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let mut got = collected();
    got.watch = watch_section::read(&watch_answer(vec![
        watch_row(
            "GitHub Actions",
            "架空/自動化 前確の見張り",
            WatchState::Stopped,
            Some("2026-12-22T07:30:00+09:00"),
            Some(3),
            "2 日より長く定期の実行がありません",
        ),
        watch_row(
            "GAS",
            "心拍",
            WatchState::NotConfigured,
            None,
            None,
            "設定なし",
        ),
        watch_row("HR_HR", "notice", WatchState::Ok, None, None, ""),
    ]));
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let mut w = worker_with(&audit, &api, staff_all(), &[(CS_A, Role::Cs)], false);
    assert_eq!(w.deliver_all(day, now, &got).await.unwrap(), store::SENT);
    let sent = sent.lock().unwrap();
    let cs = words(&sent[0]);
    assert!(!cs.contains("止まっているもの"), "{cs}");
    let owner = words(&sent[1]);
    let first = owner.find("止まっているもの").expect("欄がある");
    assert!(
        first < owner.find("今日の MTG").unwrap_or(usize::MAX),
        "先頭に出る: {owner}"
    );
    assert!(
        owner.contains("GitHub Actions「架空/自動化 前確の見張り」: 止まっています。最後に動いたのは 12/22 07:30（3 日前）"),
        "{owner}"
    );
    assert!(
        owner.contains("設定が無くて見張れていないもの: GAS「心拍」"),
        "{owner}"
    );
    // 動いているものは出さない
    assert!(!owner.contains("notice"), "{owner}");
}

/// 前日の確認のまとめは、どの日の 1 通がどうなったかだけを書く (届いたか分からない日を「失敗しました」と言わない)。
#[test]
fn the_morning_post_is_reported_in_its_own_words() {
    use crate::flow::watch::{WatchState, MAEKAKU_MORNING};
    let note = "12/25 の 1 通は、出たか分かりません";
    let Read::Daily { items, .. } = watch_section::read(&watch_answer(vec![watch_row(
        "HR_HR",
        MAEKAKU_MORNING,
        WatchState::Failed,
        None,
        None,
        note,
    )])) else {
        panic!()
    };
    assert_eq!(items, [format!("• HR＿HR「{MAEKAKU_MORNING}」: {note}")]);
}

/// 止まっているものも見られなかったものも無い日は、欄を出さない (設定が無いだけでは毎日知らせない)。
#[test]
fn quiet_foundations_are_not_shown() {
    use crate::flow::watch::WatchState;
    let read = watch_section::read(&watch_answer(vec![
        watch_row(
            "GAS",
            "心拍",
            WatchState::NotConfigured,
            None,
            None,
            "設定なし",
        ),
        watch_row("HR_HR", "x", WatchState::Ok, None, None, ""),
        watch_row(
            "GitHub Actions",
            "止めたもの",
            WatchState::ExpectedOff,
            None,
            None,
            "止めてあります",
        ),
    ]));
    let composed = message::compose(
        d(DAY),
        Role::Owner,
        &[(Kind::Watch, read)],
        &store::Before::default(),
        "https://app.example.com",
    );
    assert!(composed.text.is_none());
}

/// 見られなかったものだけの日も、欄を出す (止まっていないとは言い切れない)。
#[test]
fn unseen_foundations_are_shown() {
    use crate::flow::watch::WatchState;
    let read = watch_section::read(&watch_answer(vec![watch_row(
        "GitHub Actions",
        "架空/自動化",
        WatchState::Unseen,
        None,
        None,
        "GitHub が HTTP 401 を返しました",
    )]));
    let composed = message::compose(
        d(DAY),
        Role::Owner,
        &[(Kind::Watch, read)],
        &store::Before::default(),
        "https://app.example.com",
    );
    let text = composed.text.expect("欄が出る").plain();
    assert!(
        text.contains("GitHub Actions「架空/自動化」（GitHub が HTTP 401 を返しました）"),
        "{text}"
    );
    assert!(text.contains("止まっていないとは言い切れません"), "{text}");
}

/// 無料の枠切れは、始まった日と、そのあとは週 1 回だけ知らせる。直ったら忘れ、また始まれば知らせる。
#[test]
fn quota_outage_is_told_on_the_first_day_and_then_weekly() {
    use crate::flow::watch::WatchState;
    let quota = || {
        watch_row(
            "GitHub Actions",
            "架空/自動化 夜の更新",
            WatchState::QuotaOut,
            Some("2026-12-22T06:00:00+09:00"),
            Some(1),
            "",
        )
    };
    let unseen = || {
        watch_row(
            "GitHub Actions",
            "架空/自動化",
            WatchState::Unseen,
            None,
            None,
            "x",
        )
    };
    let mut before = store::Before::default();
    let mut told = |on: &str, rows: Vec<crate::flow::watch::WatchRow>| {
        let read = watch_section::read(&watch_answer(rows));
        let c = message::compose(
            d(on),
            Role::Owner,
            &[(Kind::Watch, read)],
            &before,
            "https://app.example.com",
        );
        before.seen = c.seen;
        c.text
            .is_some_and(|t| t.plain().contains("無料の枠が切れて"))
    };
    assert!(told("2026-12-23", vec![quota()]), "始まった日");
    assert!(!told("2026-12-24", vec![quota()]));
    // 見られなかった日をはさんでも、数え直さない
    assert!(!told("2026-12-25", vec![unseen()]));
    assert!(!told("2026-12-28", vec![quota()]));
    assert!(told("2026-12-30", vec![quota()]), "7 日たった");
    assert!(!told("2026-12-31", vec![quota()]));
    // 直った後にまた切れたら、その日に知らせる
    assert!(!told("2027-01-04", vec![]));
    assert!(told("2027-01-05", vec![quota()]));
}

/// 枠が切れる月は実行時間も線を超える。一緒に出ても、毎朝は知らせない。月が変わって超えたら、また知らせる。
/// 本番の版が古いことも、1 回知らせたら続けては知らせない。
#[test]
fn minutes_and_stale_deploy_are_not_told_every_morning() {
    use crate::flow::watch::{ActionsMinutes, WatchState};
    let mut before = store::Before::default();
    let mut told = |on: &str, month: &str, minutes: u32, deploy: Option<&str>| -> String {
        let mut rows = vec![watch_row(
            "GitHub Actions",
            "架空/自動化 夜の更新",
            WatchState::QuotaOut,
            Some("2026-12-22T06:00:00+09:00"),
            Some(1),
            "",
        )];
        rows.extend(deploy.map(|v| {
            watch_row(
                crate::flow::watch_deploy::SOURCE,
                v,
                WatchState::Stopped,
                None,
                Some(0),
                "12/22 14:00 より後に main に入った版が、本番に出ていません",
            )
        }));
        let mut w = watch_answer(rows);
        w.actions_minutes = Some(ActionsMinutes {
            month: month.into(),
            minutes,
            alert_at: 1_400,
            partial: false,
        });
        let c = message::compose(
            d(on),
            Role::Owner,
            &[(Kind::Watch, watch_section::read(&w))],
            &before,
            "https://app.example.com",
        );
        before.seen = c.seen;
        c.text.map(|t| t.plain()).unwrap_or_default()
    };
    let first = told("2026-12-23", "2026-12", 1_500, Some("aaaaaaaa"));
    assert!(first.contains("無料の枠が切れて"), "{first}");
    assert!(first.contains("1500 分で、1400 分を超えました"), "{first}");
    assert!(
        first.contains(
            "本番の版「aaaaaaaa」: 12/22 14:00 より後に main に入った版が、本番に出ていません"
        ),
        "{first}"
    );
    for day in ["2026-12-24", "2026-12-25", "2026-12-28", "2026-12-29"] {
        assert_eq!(told(day, "2026-12", 1_600, Some("aaaaaaaa")), "", "{day}");
    }
    assert!(told("2026-12-30", "2026-12", 1_700, None).contains("1700 分"));
    // 次の版がまた出なくなったら、その日に知らせる
    assert!(told("2026-12-31", "2026-12", 1_700, Some("bbbbbbbb")).contains("本番の版"));
    assert_eq!(told("2027-01-04", "2027-01", 10, Some("bbbbbbbb")), "");
    assert!(told("2027-01-05", "2027-01", 1_401, None).contains("2027-01 の実行時間が 1401 分"));
}

// ───────── 休みの表 (D158) と、同じ用件を 1 通に 1 回 (D159) ─────────

/// 決まりの表の休み (12/29〜1/3 と 1/11 など)。
fn holidays() -> BusinessCalendar {
    let (days, yearly) = crate::flow::rules::FlowConfig::default_rules().holiday_set();
    BusinessCalendar::new(days, yearly)
}

/// 祝日・年末年始は、送る時刻になっても何もしない。行も作らない。
#[tokio::test]
async fn holidays_are_not_sent_and_leave_no_row() {
    let (audit, conn) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let mut w = worker(&audit, &api, me());
    w.switched = true;
    let service = JobReadService::for_test("http://127.0.0.1:1".into());
    for day in ["2026-12-31", "2027-01-11"] {
        let now = jst(&format!("{day}T08:45"));
        assert_eq!(
            phase(now, w.cfg.time).1,
            Phase::Send { last_call: false },
            "平日"
        );
        w.tick(&service, now).await;
        assert_eq!(w.done, Some(d(day)), "その日はもう見ない");
    }
    assert!(sent.lock().unwrap().is_empty() && statuses(&conn).is_empty());
    let p = |t: &str| super::phase(jst(t), w.cfg.time, &holidays()).1;
    assert_eq!(p("2027-01-04T08:45"), Phase::Send { last_call: false });
    assert_eq!(p("2027-01-11T12:00"), Phase::Idle, "過ぎた日にも数えない");
}

/// 行の無い祝日・年末年始を「届かなかった日」に数えない。営業日の抜けは数える。
#[tokio::test]
async fn holidays_are_not_counted_as_undelivered() {
    let (audit, _) = start_sqlite_audit().await;
    let mut w = worker(&audit, "http://127.0.0.1:1", me());
    store::switch(&audit, Some(OWNER_MAIL), jst("2026-12-28T08:00"))
        .await
        .unwrap();
    w.cal = holidays();
    let before = store::before(&audit, d("2027-01-12"), OWNER_MAIL, &w.cal, |x| w.end(x))
        .await
        .unwrap();
    let want = [
        "2026-12-28",
        "2027-01-04",
        "2027-01-05",
        "2027-01-06",
        "2027-01-07",
        "2027-01-08",
    ];
    assert_eq!(before.failed, want.map(d));
    // 管理者の口の日数も同じ
    w.report(d("2027-01-04"), jst("2027-01-04T08:00")).await;
    assert_eq!(shown(w.task), ("retrying".into(), 1));
}

/// 今週の見直しの行を出すのは週の最初の営業日。
#[test]
fn the_weekly_day_is_the_first_business_day() {
    let cal = holidays();
    let first = |day: &str| cal.is_first_of_week(d(day));
    assert!(first("2027-01-04") && first("2027-01-18"));
    assert!(
        !first("2027-01-11") && first("2027-01-12"),
        "成人の日の翌日"
    );
    assert!(!first("2027-01-13") && !first("2027-01-09"));
    assert!(!first("2026-12-31") && !first("2027-01-01"));
}

/// 前の営業日の取得が新しければ、祝日を挟んでも「古い」としない。
#[test]
fn a_gap_over_holidays_is_not_old() {
    let mut a = collected().mtg.unwrap();
    a.data_day = Some(d("2026-12-28"));
    let text = |cal: &BusinessCalendar| {
        let none = HashSet::new();
        let read = super::read_mtg(&a, d("2027-01-04"), &none, &none, cal);
        compose(Role::Owner, &[(Kind::Mtg, read)], &store::Before::default()).0
    };
    assert!(text(&weekends()).is_some_and(|t| t.contains("12/28")));
    assert!(!text(&holidays()).unwrap_or_default().contains("12/28"));
}

/// 「今日の MTG」の件数に入る約束・準備だけを、「やること」から外す材料にする。済みにした約束は件数から減る。
#[test]
fn todays_mtg_owns_its_promises_and_done_ones_are_gone() {
    let mut items = vec![
        item("写真を送る", Who::Ours, true),
        item("原稿を直す", Who::Ours, false),
        item("写真を送る", Who::Customer, false),
        item("日程を決める", Who::Both, false),
    ];
    for (i, mark) in items.iter_mut().zip(["m1", "m2", "m1", "m3"]) {
        i.mark = mark.into();
    }
    let zoom = [SourceKind::Zoom];
    let mut a = ReminderAnswer {
        cards: vec![
            deal_card("11", "甲", "甲", DAY, Some("10:00"), &zoom, items),
            deal_card("12", "乙", "乙", DAY, Some("11:00"), &zoom, vec![]),
            deal_card(
                "13",
                "丙",
                "丙",
                "2026-12-28",
                None,
                &zoom,
                vec![item("別の日", Who::Ours, false)],
            ),
        ],
        data_day: Some(d(DAY)),
        ..Default::default()
    };
    let key = |mark: &str| format!("J20c:11:2026-12-11:{mark}");
    let set = |v: &[String]| v.iter().cloned().collect::<HashSet<_>>();
    let today = message::in_mtg(&a, d(DAY));
    assert_eq!(today.deals, set(&["11".into(), "12".into()]));
    assert_eq!(today.promises, set(&[key("m1"), key("m2")]));

    // 済みにすると、弊社の分だけ印が付く (同じ文のお客様の約束には効かない)
    mark_done(&mut a.cards, |k| k == key("m1"));
    let done: Vec<bool> = (a.cards[0].items.iter())
        .map(|i| i.state == ItemState::Done)
        .collect();
    assert_eq!(done, [true, false, false, false]);
    assert!(!a.cards[0].items[0].overdue);
    assert_eq!(message::in_mtg(&a, d(DAY)).promises, set(&[key("m2")]));

    let prep = set(&["12".into()]);
    let read = super::read_mtg(&a, d(DAY), &HashSet::new(), &prep, &weekends());
    let text = compose(Role::Cs, &[(Kind::Mtg, read)], &store::Before::default())
        .0
        .unwrap();
    assert!(
        text.contains("弊社の作業 2 件\n") && !text.contains("期限を過ぎた"),
        "{text}"
    );
    assert_eq!(text.matches("定期 MTG の準備が").count(), 1, "{text}");
    assert!(text.contains("乙"), "弊社の作業が無くても並べる: {text}");
    assert!(!text.contains("残っている作業は見つかりません"), "{text}");
    hide_promises(&mut a.cards[0]);
    assert_eq!(a.cards[0].hidden_items, Some(3), "済みは件数から外す");
}

/// 「やること」に名前の出た案件は「応募が急に減った案件」に並べず、次の日に「新しい」とも出さない。
#[test]
fn a_quiet_deal_told_in_the_flow_section_is_not_repeated() {
    let (day, now) = (d(DAY), jst("2026-12-25T08:45"));
    let got = collected();
    let who = Audience {
        role: Role::Manager,
        only: None,
    };
    let ids: Vec<String> = match got
        .reads(day, now, &who, None)
        .into_iter()
        .find(|r| r.0 == Kind::Drops)
    {
        Some((_, Read::Listed { now, .. })) => now.into_keys().collect(),
        other => panic!("{other:?}"),
    };
    assert!(ids.len() >= 2, "{ids:?}");
    let flow = flow_section::Section {
        read: Read::Plain(vec![]),
        prep: HashSet::new(),
        quiet: [ids[0].clone()].into(),
    };
    let empty: BTreeMap<String, String> =
        [(message::READ.to_string(), "2026-12-24".to_string())].into();
    let mut before = store::Before::default();
    before.seen.insert(Kind::Drops.key().into(), empty);
    let text = |flow: Option<&flow_section::Section>, before: &store::Before| {
        let reads: Vec<_> = (got.reads(day, now, &who, flow).into_iter())
            .filter(|r| r.0 == Kind::Drops)
            .collect();
        compose(Role::Manager, &reads, before)
    };
    let link = |id: &str| format!("/app/job-copy?deal={id}|");
    let (first, seen) = text(Some(&flow), &before);
    let first = first.unwrap();
    assert!(
        !first.contains(&link(&ids[0])) && first.contains(&link(&ids[1])),
        "{first}"
    );
    before.seen = seen;
    let next = text(None, &before).0.unwrap_or_default();
    assert!(!next.contains(&link(&ids[0])), "{next}");
}
