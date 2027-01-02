//! 求人の自動作成の実行と案件 (取引 ID) の結び付け・見られる範囲のテスト。本物の MiniMax・HubSpot・Turso は呼ばない。
use super::*;
use crate::audit::fake_turso::{start_sqlite_audit_with_queries, SharedConn};
use crate::auth::{
    LOGIN_METHOD_GOOGLE_OIDC, LOGIN_METHOD_PASSWORD_INTERNAL, SESSION_LOGIN_METHOD_KEY,
    SESSION_USER_KEY,
};
use crate::crm::rbac::CrmAccess;

const MEMBER: &str = "member@f-a-c.co.jp";
const DEAL: &str = "901";

struct Fixture {
    state: Arc<AppState>,
    conn: SharedConn,
    queries: Arc<std::sync::Mutex<Vec<String>>>,
}

async fn setup() -> Fixture {
    let (audit, conn, queries) = start_sqlite_audit_with_queries().await;
    // 一覧の 10 秒の控えはプロセス共通。テストごとに空にする。
    list_cache().lock().await.clear();
    let mut state = crate::handlers::admin::contract_tests::test_state(Some(audit));
    Arc::get_mut(&mut state).unwrap().config.consulting_testers =
        crate::auth::consulting_testers::ConsultingTesters::from_list(MEMBER);
    Fixture {
        state,
        conn,
        queries,
    }
}

/// 一覧の控えがプロセス共通なので、このファイルのテストは 1 本ずつ走らせる。
fn guard() -> &'static tokio::sync::Mutex<()> {
    static G: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    G.get_or_init(Default::default)
}

async fn session(email: &str, method: &str) -> Session {
    let s = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
    s.insert(SESSION_USER_KEY, email).await.unwrap();
    s.insert(SESSION_LOGIN_METHOD_KEY, method).await.unwrap();
    s
}
async fn google() -> Session {
    session(MEMBER, LOGIN_METHOD_GOOGLE_OIDC).await
}
async fn password() -> Session {
    session(MEMBER, LOGIN_METHOD_PASSWORD_INTERNAL).await
}

/// どこにも届かない MiniMax (閉じたポートの代理を通す)。作り始めの確認だけに使う。
fn dead_minimax() -> Option<MiniMax> {
    Some(MiniMax {
        http: reqwest::Client::builder()
            .proxy(reqwest::Proxy::all("http://127.0.0.1:1").unwrap())
            .build()
            .unwrap(),
        key: "synthetic".into(),
        model: "synthetic".into(),
    })
}

fn seed(f: &Fixture, id: &str, deal: &str, created_at: &str, result: &str) {
    let c = f.conn.lock().unwrap();
    c.execute(
        "INSERT INTO jobgen_auto_runs(id,stage,title,created_by,created_at,updated_at,status,base_run_id,error,result) VALUES(?1,'first','合成の職種','other@f-a-c.co.jp',?2,?2,'done','','',?3)",
        [id, created_at, result],
    )
    .unwrap();
    if !deal.is_empty() {
        c.execute(
            "INSERT INTO jobgen_auto_run_deals(run_id,deal_id) VALUES(?1,?2)",
            [id, deal],
        )
        .unwrap();
    }
}

async fn read(r: Response) -> (StatusCode, Value) {
    let status = r.status();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}
async fn start(f: &Fixture, s: Session, body: Value) -> (StatusCode, Value) {
    let mut headers = HeaderMap::new();
    headers.insert("x-requested-with", "fetch".parse().unwrap());
    let body: StartBody = serde_json::from_value(body).unwrap();
    read(
        start_run(
            f.state.clone(),
            s,
            headers,
            body,
            &CrmAccess::from_list(""),
            dead_minimax(),
        )
        .await,
    )
    .await
}
async fn list(f: &Fixture, s: Session, deal: &str) -> (StatusCode, Vec<String>, Value) {
    let q = ListQuery { deal: deal.into() };
    let (status, v) = read(list_runs(f.state.clone(), s, q, &CrmAccess::from_list("")).await).await;
    let ids = v["runs"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|r| r["id"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default();
    (status, ids, v)
}
async fn get(f: &Fixture, s: Session, id: &str) -> (StatusCode, Value) {
    read(get_run(f.state.clone(), s, id.into(), &CrmAccess::from_list("")).await).await
}
fn deal_in_db(f: &Fixture, run: &str) -> Option<String> {
    f.conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT deal_id FROM jobgen_auto_run_deals WHERE run_id=?1",
            [run],
            |r| r.get(0),
        )
        .ok()
}
fn count(f: &Fixture, table: &str) -> i64 {
    f.conn
        .lock()
        .unwrap()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

const A: &str = "00000000-0000-4000-8000-00000000000a";
const B: &str = "00000000-0000-4000-8000-00000000000b";
const C: &str = "00000000-0000-4000-8000-00000000000c";
const DONE: &str = r#"{"source_text":"合成","hrhacker":{"row":[]}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn starting_from_a_deal_records_the_deal_and_starting_without_one_does_not() {
    let _g = guard().lock().await;
    let f = setup().await;
    let (st, v) = start(
        &f,
        google().await,
        json!({"stage":"first","posting_text":"合成の求人票","deal_id":DEAL}),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let run = v["id"].as_str().unwrap().to_owned();
    assert_eq!(deal_in_db(&f, &run).as_deref(), Some(DEAL));

    // 今までの body (deal_id なし) はそのまま通り、案件なしで残る。パスワードのログインでも従来どおり。
    let (st, v) = start(
        &f,
        password().await,
        json!({"stage":"first","posting_text":"合成の求人票"}),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let plain = v["id"].as_str().unwrap().to_owned();
    assert_eq!(deal_in_db(&f, &plain), None);
    assert_eq!(count(&f, "jobgen_auto_runs"), 2);

    let (_, ids, v) = list(&f, google().await, DEAL).await;
    assert_eq!(ids, [run]);
    assert_eq!(v["runs"][0]["deal_id"], DEAL);
}

#[tokio::test(flavor = "multi_thread")]
async fn old_runs_without_a_deal_stay_readable_by_everyone_who_could_read_them() {
    let _g = guard().lock().await;
    let f = setup().await;
    seed(&f, A, "", "2026-12-01T00:00:00Z", DONE);
    let (st, ids, v) = list(&f, password().await, "").await;
    assert_eq!((st, ids), (StatusCode::OK, vec![A.to_owned()]));
    assert_eq!(v["runs"][0]["deal_id"], "");
    let (st, v) = get(&f, password().await, A).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["run"]["result"]["source_text"], "合成");
}

#[tokio::test(flavor = "multi_thread")]
async fn deal_runs_follow_the_deal_reading_rule() {
    let _g = guard().lock().await;
    let f = setup().await;
    seed(&f, A, "", "2026-12-01T00:00:00Z", DONE);
    seed(&f, B, DEAL, "2026-12-02T00:00:00Z", DONE);
    seed(&f, C, "902", "2026-12-03T00:00:00Z", DONE);

    // 会社の Google ログイン: 担当でない人の実行も読める (案件そのものと同じ決まり)。案件で絞ると混ざらない。
    let (_, ids, _) = list(&f, google().await, "").await;
    assert_eq!(ids, [C, B, A]);
    let (_, ids, _) = list(&f, google().await, DEAL).await;
    assert_eq!(ids, [B]);
    assert_eq!(get(&f, google().await, B).await.0, StatusCode::OK);

    // 案件を読めないログイン: 一覧から消え (控えが残っていても)、1 件も開けず、始められない。
    let denied = [
        password().await,
        session("guest@example.test", LOGIN_METHOD_GOOGLE_OIDC).await,
        // 案件は読めるが、テスターでない人。
        session("staff@f-a-c.co.jp", LOGIN_METHOD_GOOGLE_OIDC).await,
    ];
    for s in denied {
        assert_eq!(list(&f, s.clone(), "").await.1, [A]);
        assert_eq!(list(&f, s.clone(), DEAL).await.0, StatusCode::FORBIDDEN);
        let (st, v) = get(&f, s.clone(), B).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert!(v.get("run").is_none());
        for body in [
            json!({"stage":"first","posting_text":"合成","deal_id":DEAL}),
            json!({"stage":"full","mtg_text":"合成","base_run_id":B}),
        ] {
            assert_eq!(start(&f, s.clone(), body).await.0, StatusCode::FORBIDDEN);
        }
    }
    assert_eq!(count(&f, "jobgen_auto_runs"), 3);
    assert_eq!(count(&f, "jobgen_auto_run_deals"), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn people_who_are_not_testers_keep_the_usual_way_without_a_deal() {
    let _g = guard().lock().await;
    let mut f = setup().await;
    // 設定が無いときは、誰も案件から使えない。
    Arc::get_mut(&mut f.state)
        .unwrap()
        .config
        .consulting_testers = Default::default();
    seed(&f, A, "", "2026-12-01T00:00:00Z", DONE);
    seed(&f, B, DEAL, "2026-12-02T00:00:00Z", DONE);
    let (st, v) = get(&f, google().await, B).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(v["code"], "consulting_tester_only");
    // 案件なしは、一覧・開く・初稿・完全体とも今までどおり。一覧は 10 秒の控えから返る。
    assert_eq!(list(&f, google().await, "").await.1, [A]);
    seed(&f, C, "", "2026-12-03T00:00:00Z", DONE);
    assert_eq!(list(&f, google().await, "").await.1, [A]);
    list_cache().lock().await.clear();
    assert_eq!(list(&f, google().await, "").await.1, [C, A]);
    assert_eq!(get(&f, google().await, A).await.0, StatusCode::OK);
    for body in [
        json!({"stage":"first","posting_text":"合成の求人票"}),
        json!({"stage":"full","mtg_text":"合成のMTG","base_run_id":A}),
    ] {
        let (st, v) = start(&f, google().await, body).await;
        assert_eq!(st, StatusCode::ACCEPTED);
        assert_eq!(deal_in_db(&f, v["id"].as_str().unwrap()), None);
    }
}

/// 案件なしの使い方で監査 DB に送る SQL は、案件とつなぐ前と同じ回数・同じ順。
/// 無効化・役割の照会は 5 分覚えるので、このテストだけのアドレスで数える。
#[tokio::test(flavor = "multi_thread")]
async fn the_usual_way_without_a_deal_adds_no_queries() {
    let _g = guard().lock().await;
    for (email, method) in [
        ("plain-count@f-a-c.co.jp", LOGIN_METHOD_GOOGLE_OIDC),
        ("plain-count2@f-a-c.co.jp", LOGIN_METHOD_PASSWORD_INTERNAL),
    ] {
        let f = setup().await;
        seed(&f, A, "", "2026-12-01T00:00:00Z", DONE);
        let sent = || std::mem::take(&mut *f.queries.lock().unwrap());
        let s = session(email, method).await;
        sent();
        assert_eq!(list(&f, s.clone(), "").await.1, [A]);
        let q = sent();
        assert_eq!(q.len(), 1, "{q:?}");
        assert!(q[0].contains("FROM jobgen_auto_runs"), "{q:?}");
        // 控えがある間は 1 回も送らない。
        assert_eq!(list(&f, s.clone(), "").await.1, [A]);
        assert_eq!(sent(), Vec::<String>::new());
        assert_eq!(get(&f, s.clone(), A).await.0, StatusCode::OK);
        assert_eq!(sent().len(), 1);
        // 始めるときの最初の書き込みも、実行の行だけ。
        let body = json!({"stage":"first","posting_text":"合成の求人票"});
        assert_eq!(start(&f, s, body).await.0, StatusCode::ACCEPTED);
        let q = sent();
        assert!(q[0].contains("INSERT INTO jobgen_auto_runs"), "{q:?}");
        assert!(q.iter().all(|q| !q.contains("accounts")), "{q:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_runs_are_not_pushed_out_of_the_list_by_newer_deal_runs() {
    let _g = guard().lock().await;
    let f = setup().await;
    seed(&f, A, "", "2026-12-01T00:00:00Z", DONE);
    for n in 0..50 {
        let id = format!("10000000-0000-4000-8000-{n:012}");
        seed(&f, &id, DEAL, "2026-12-02T00:00:00Z", DONE);
    }
    // 案件を読める人の一覧は、今までどおり新しい 50 件。
    let (_, ids, _) = list(&f, google().await, "").await;
    assert_eq!(ids.len(), 50);
    assert!(!ids.contains(&A.to_owned()));
    // 案件を読めない人には、案件なしの古い実行が出る。その後に読んだ人の一覧も減らない。
    assert_eq!(list(&f, password().await, "").await.1, [A]);
    list_cache().lock().await.clear();
    assert_eq!(list(&f, password().await, "").await.1, [A]);
    assert_eq!(list(&f, google().await, "").await.1.len(), 50);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_full_version_stays_with_the_deal_of_its_first_draft() {
    let _g = guard().lock().await;
    let f = setup().await;
    seed(&f, A, "", "2026-12-01T00:00:00Z", DONE);
    seed(&f, B, DEAL, "2026-12-02T00:00:00Z", DONE);
    // 案件を書かなくても土台の案件を引き継ぐ。
    let (st, v) = start(
        &f,
        google().await,
        json!({"stage":"full","mtg_text":"合成のMTG","base_run_id":B}),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(
        deal_in_db(&f, v["id"].as_str().unwrap()).as_deref(),
        Some(DEAL)
    );
    // 別の案件へは持ち出せない。
    let (st, _) = start(
        &f,
        google().await,
        json!({"stage":"full","mtg_text":"合成のMTG","base_run_id":B,"deal_id":"902"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // 案件なしの初稿を土台に、案件の完全体は作れる。
    let (st, v) = start(
        &f,
        google().await,
        json!({"stage":"full","mtg_text":"合成のMTG","base_run_id":A,"deal_id":"902"}),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(
        deal_in_db(&f, v["id"].as_str().unwrap()).as_deref(),
        Some("902")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deal_id_that_is_not_a_number_is_refused_before_anything_is_written() {
    let _g = guard().lock().await;
    let f = setup().await;
    for bad in [
        "abc",
        "90 1",
        "1' OR '1'='1",
        "1234567890123456789012345678901",
    ] {
        let body = json!({"stage":"first","posting_text":"合成","deal_id":bad});
        assert_eq!(
            start(&f, google().await, body).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            list(&f, google().await, bad).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(count(&f, "jobgen_auto_runs"), 0);
    assert_eq!(count(&f, "jobgen_auto_run_deals"), 0);
}

/// 引き継ぎから作る初稿: 渡せるのは決まった欄と全文だけで、その案件の行からだけ、全員で 1 日 20 件まで
#[tokio::test]
async fn a_first_draft_from_the_handover_takes_only_job_fields_and_stops_at_twenty_a_day() {
    let _g = guard().lock().await;
    let f = setup().await;
    let task = format!("J19d:{DEAL}:1700000000");
    let fields =
        json!([{"label":"職種","value":"合成の職種"},{"label":"募集の人数","value":"2名"}]);
    // 知らない名前の欄は断る
    for bad in [
        json!([{"label":"プランと金額","value":"合成プラン"}]),
        json!([{"label":"困りごと","value":"合成の困りごと"}]),
        json!([{"label":"職種","value":"a"},{"label":"職種","value":"b"}]),
    ] {
        let (status, _) = start(
            &f,
            google().await,
            json!({"stage":"first","deal_id":DEAL,"from_task":task,"handover_fields":bad}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    // 別の案件の行の番号は断る
    let (status, _) = start(
        &f,
        google().await,
        json!({"stage":"first","deal_id":DEAL,"from_task":"J19d:999:1","handover_fields":fields}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&f, "jobgen_auto_runs"), 0);
    // 求人票が無くても、渡す欄があれば始められる。印を付けて残す
    let (status, v) = start(
        &f,
        google().await,
        json!({"stage":"first","deal_id":DEAL,"from_task":task,"handover_fields":fields}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{v}");
    let marked: i64 = f
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM jobgen_auto_runs WHERE base_run_id='handover'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(marked, 1);
    // 今日の分が 20 件になったら止める (理由を出す)
    let now = chrono::Utc::now().to_rfc3339();
    {
        let c = f.conn.lock().unwrap();
        for i in 0..19 {
            c.execute(
                "INSERT INTO jobgen_auto_runs(id,stage,title,created_by,created_at,updated_at,status,base_run_id,error,result) VALUES(?1,'first','','x',?2,?2,'done','handover','','')",
                [format!("h{i}"), now.clone()],
            )
            .unwrap();
        }
    }
    let (status, v) = start(
        &f,
        google().await,
        json!({"stage":"first","deal_id":DEAL,"from_task":task,"handover_fields":fields}),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert!(v.to_string().contains("1 日 20 件"), "{v}");
    // 引き継ぎを使わない初稿は、上限と関係なく始められる
    let (status, _) = start(
        &f,
        google().await,
        json!({"stage":"first","posting_text":"合成の求人票","deal_id":DEAL}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

#[test]
fn the_handover_block_keeps_only_the_allowed_fields() {
    let f = |l: &str, v: &str| HandoverField {
        label: l.into(),
        value: v.into(),
    };
    let block = handover_block(
        &[
            f("職種", "合成の\n職種"),
            f("給与", ""),
            f("募集の人数", "2名"),
        ],
        "J19d:901:1",
        "901",
    )
    .unwrap();
    assert_eq!(
        block,
        (
            "【引き継ぎから渡す欄】\n職種：合成の 職種\n募集の人数：2名".to_string(),
            String::new()
        )
    );
    // 引き継ぎの全文は、残してよい材料とは分け、改行も年齢の言葉も残して渡す
    let (kept, full) = handover_block(
        &[f("引き継ぎの全文", "1. 職種：合成\n2. 金額：30代")],
        "J19d:901:1",
        "901",
    )
    .unwrap();
    assert_eq!(kept, "");
    assert!(full.ends_with("】\n1. 職種：合成\n2. 金額：30代"), "{full}");
    assert!(full.contains("求人に書かない"), "{full}");
    let long = "あ".repeat(5001);
    assert!(handover_block(&[f("引き継ぎの全文", &long)], "J19d:901:1", "901").is_err());
    assert!(handover_block(&[f("給与", "")], "J19d:901:1", "901").is_err());
    assert!(handover_block(&[f("職種", "a")], "J19d:901:1", "").is_err());
    // 性別・年齢の入った欄は断る
    assert!(handover_block(&[f("職種", "組み立て（男性希望）")], "J19d:901:1", "901").is_err());
    assert!(handover_block(&[f("応募の条件", "20〜35歳")], "J19d:901:1", "901").is_err());
}

#[test]
fn internal_words_in_the_made_text_are_flagged() {
    let words = deny_words_of(Some("900000"), Some("合成プラン"));
    assert!(words.contains(&"90万".to_string()) && words.contains(&"900000".to_string()));
    let hr = json!({"row": {
        "キャッチコピー": "合成プランで月額900,000円",
        "仕事内容": "社内の事情で募集します",
        "案件名": "合成の職種",
    }});
    let got = handover_check(&hr, &words);
    assert!(
        got.iter()
            .any(|w| w.contains("「キャッチコピー」に「合成プラン」")),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|w| w.contains("「キャッチコピー」に「900000」")),
        "{got:?}"
    );
    assert!(
        got.iter().any(|w| w.contains("「仕事内容」に「社内」")),
        "{got:?}"
    );
    assert!(!got.iter().any(|w| w.contains("案件名")), "{got:?}");
    // 応募の条件を渡さず、求人票も無い初稿だけ、材料に無い言い切りを注意に出す
    let field = |label: &str, value: &str| HandoverField {
        label: label.into(),
        value: value.into(),
    };
    let job = [field("職種", "合成の職種")];
    let mut more = words.clone();
    more.extend(unstated_claim_words("first", &job, ""));
    let hr = json!({"row": {"メリット": "・必須資格の指定はありません", "応募資格": "経験不問"}});
    let got = handover_check(&hr, &more);
    assert!(
        got.iter().any(|w| w.contains(
            "「メリット」で「指定はありません」と言い切っていますが、材料に応募の条件がありません"
        )),
        "{got:?}"
    );
    assert!(
        got.iter().any(|w| w.contains("「応募資格」で「不問」")),
        "{got:?}"
    );
    assert!(handover_check(&hr, &words).is_empty());
    // 応募の条件を渡した・求人票を貼った・完全体の段では足さない
    let with_conditions = [
        field("職種", "合成の職種"),
        field("応募の条件", "合成の条件"),
    ];
    assert!(unstated_claim_words("first", &with_conditions, "").is_empty());
    assert!(unstated_claim_words("first", &job, "合成の求人票").is_empty());
    assert!(unstated_claim_words("full", &job, "").is_empty());
    // 性別・年齢を限る書き方。定年のような認められた書き方は除く
    let hr = json!({"row": {"応募資格": "男性のみ、30代まで", "メリット": "定年60歳"}});
    let got = handover_check(&hr, &[]);
    assert!(
        got.iter()
            .any(|w| w.contains("「応募資格」に性別・年齢を限る書き方")),
        "{got:?}"
    );
    assert!(!got.iter().any(|w| w.contains("メリット")), "{got:?}");
}

/// 引き継ぎの全文を使った結果には、全文から写った所を残さない。できた文・確かめた事実の値・残してよい材料の引用は残す
#[test]
fn the_result_keeps_nothing_copied_from_the_full_handover() {
    let secret = "合成の困りごとで前の会社とは終わった";
    let out = json!({
        "source_text": "職種：合成の職種", "strategy": {"pain": secret},
        "persona_rewrite": {"used": true, "changed": ["merit"], "rejected": [format!("merit: {secret}")]},
        "tidy_notes": [format!("給与: 外しました（{secret}）")], "review_notes": {"catch": secret},
        "facts": {
            "職種": {"value": "合成の職種", "evidence_quote": "職種：合成の職種", "status": "verified"},
            "勤務地": {"value": "合成市", "evidence_quote": secret, "status": "verified"},
            "給与": {"value": secret, "evidence_quote": "", "status": "rejected"},
        },
        "hrhacker": {
            "row": {"仕事内容": "合成の文"}, "unsupported_numbers": [format!("再レビュー: {secret}")],
            "generated_fields": {"catch": {"value": "", "issues": [format!("再レビュー（軽微）: {secret}"), "文字数が多い"]}},
        },
    });
    let got = without_private(out, "職種：合成の職種");
    assert!(!got.to_string().contains("困りごと"), "{got}");
    assert_eq!(got["facts"]["勤務地"]["value"], "合成市");
    assert_eq!(got["facts"]["職種"]["evidence_quote"], "職種：合成の職種");
    assert_eq!(got["hrhacker"]["row"]["仕事内容"], "合成の文");
    let issues = &got["hrhacker"]["generated_fields"]["catch"]["issues"];
    assert_eq!(issues[1], "文字数が多い");
    assert!(got["tidy_notes"][0].as_str().unwrap().starts_with("給与: "));
}
