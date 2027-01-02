//! 借りた録画の 3 つの守りの試験。偽の Zoom・HubSpot・AI と SQLite の監査 DB を使う。名前はすべて架空。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::config::PracticeEnv;
use super::create::{NewDeal, NewKind};
use super::gate::{Act, Gate};
use super::recording::{self, MakeState, Part, Rec};
use super::tests::*;
use super::words::{self, Word};
use crate::consulting_sync::ai::MiniMax;
use crate::deal_note::zoom::Zoom;
use crate::flow::actions::FlowActionState;
use crate::hubspot::{ClientOptions, HubSpotClient};

/// 録画を借りる元の取引
const SOURCE: &str = "8001";
const COMPANY: &str = "架空運輸";

/// 元の顧客の言葉 (文字起こし・HubSpot にだけ出てくる)
const SECRETS: &[&str] = &[
    "ひかり精工",
    "ヒカリ精工",
    "星野",
    "みどり町工場",
    "月岡",
    "水沢",
    "hikari-seiko",
    "1234-5678",
    "１２３４",
    "杉並区",
];

fn transcript() -> String {
    let mut t = String::from("WEBVTT\n\n1\n00:00:01.000 --> 00:00:03.000\n");
    for l in [
        "月岡 進: ひかり精工の星野様、本日はありがとうございます。株式会社 ひかり 精工 さまですね",
        "星野 大樹: はい、ヒカリ精工の星野です。みどり町工場の採用の件で",
        "水沢: 横から失礼します、水沢です",
        "星野 大樹: 携帯は 090-1234-5678、全角なら０９０ー１２３４ー５６７８です。メールは hoshino@hikari-seiko.example.jp です",
        "星野 大樹: 住所は東京都杉並区架空町1-2-3です。予算は月30万円で考えています",
        "月岡 進: 承知しました。配送の方を3名、4月までにですね",
    ] {
        t.push_str(l);
        t.push_str("\n\n2\n00:00:04.000 --> 00:00:05.000\n");
    }
    for _ in 0..40 {
        t.push_str("月岡 進: 応募の状況を確かめて、次のお打ち合わせでご報告します\n\n");
    }
    t
}

/// 偽のサーバに届いたもの
#[derive(Default)]
struct Seen {
    base: String,
    /// 読み取りでない呼び出し (メソッド, パス, 本文)
    writes: Vec<(String, String, Value)>,
    /// AI に渡した文
    prompts: Vec<String>,
    /// AI の答えに混ぜる言葉
    ai_says: String,
    /// HubSpot の会社を読めなくする
    down: bool,
    reads: usize,
}
type Shared = Arc<Mutex<Seen>>;

async fn fake(State(seen): State<Shared>, req: Request<Body>) -> Response {
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    let body = to_bytes(req.into_body(), 1 << 22).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut s = seen.lock().unwrap();
    s.reads += 1;
    let refs = |id: &str| json!({"results": [{"toObjectId": id, "associationTypes": []}]});
    let one = |id: &str, p: Value| json!({"results": [{"id": id, "properties": p}]});
    let v = match path.as_str() {
        "/chat/completions" => {
            let prompt = body["messages"][0]["content"].as_str().unwrap().to_string();
            let says = s.ai_says.clone();
            let out = if prompt.contains("mtg_type") {
                json!({
                    "customer_name": "", "mtg_type": "定期運用報告", "saiyou_shinchoku": {"oubo": "12"},
                    "kenen": [], "zenmuki": [], "shisaku": [{"point": format!("求人の文を直す{says}"), "quote_no": 1}],
                    "yakusoku": [{"task": "写真を送る", "owner": "顧客", "due": ""}],
                    "keiyaku": {"joutai": "言及なし", "manryou_jiki": "", "quote_no": 0},
                    "kaiyaku_risk": {"level": "判定不可", "riyuu": "契約の話が無い", "quote_nos": []}, "next_mtg": ""
                })
            } else {
                let mut o = serde_json::Map::new();
                for stage in [
                    crate::deal_note::note::Stage::One,
                    crate::deal_note::note::Stage::Two,
                ] {
                    for k in stage.keys() {
                        o.insert(k.into(), json!(""));
                    }
                }
                o.insert("shokushu".into(), json!(format!("配送{says}")));
                Value::Object(o)
            };
            s.prompts.push(prompt);
            json!({"choices": [{"message": {"content": out.to_string()}, "finish_reason": "stop"}]})
        }
        "/token_plan/remains" => json!({"model_remains": [
            {"model_name": "general", "current_weekly_remaining_percent": 90}
        ]}),
        "/vtt" => return transcript().into_response(),
        p if p.starts_with("/meetings/") => json!({
            "duration": 48, "topic": "ひかり精工 星野様 ご商談",
            "recording_files": [{"file_type": "TRANSCRIPT", "download_url": format!("{}/vtt", s.base)}]
        }),
        p if p.starts_with("/past_meetings/") => json!({"participants": [
            {"name": "月岡 進", "user_email": "tsukioka@f-a-c.co.jp"},
            {"name": "星野 大樹", "user_email": "hoshino@hikari-seiko.example.jp"},
        ]}),
        "/crm/v3/objects/deals/8001" => json!({"id": SOURCE, "properties": {
            "dealname": "新規＿株式会社ひかり精工＿みどり町工場", "consultant": "601", "tanntousya": "星野",
            "kessaishamei": "森 一", "daihyou": "代表取締役 雪村 要", "representative_name_kana": "ユキムラ カナメ",
            "honsya": "本条様", "name_of_person_in_charge": "星野 大樹", "hurigana_": "ホシノ ダイキ",
            "bpo_48": "不明", "jizenanketo_tantou_namae": "千早 (AB)", "office_name": "青葉製作所",
            "name_sub": "本社", "jizenanketo_kyoten": "若草センター", "shokaianketo_kyoten": "白波センター",
            "risuto_adoresu": "list@one.example.jp", "ai__": "ai@two.example.jp",
            "invoice_mail_address_1": "seikyu@three.example.jp、keiri@four.example.jp",
            "invoice_mail_address_2": "b@five.example.jp", "invoice_mail_address_3": "c@six.example.jp",
            "sending_address_of_cloud_sign": "sign@seven.example.jp",
            "telephone_number": "03-9876-5432 / 045 987 6543", "tel_top": "0120-111-222 受付",
            "mailing_address": "架空県架空市9-8", "head_office_address_kana": "カクウケンミドリマチ",
            "istantousha": "602"
        }}),
        "/crm/v3/objects/deals/7001" => {
            json!({"id": DEAL, "properties": {"dealname": "【練習】架空運輸", "dealstage": "1"}})
        }
        "/crm/v4/objects/deals/8001/associations/companies" if s.down => {
            return StatusCode::BAD_GATEWAY.into_response()
        }
        "/crm/v4/objects/deals/8001/associations/companies" => refs("81"),
        "/crm/v4/objects/deals/8001/associations/contacts" => refs("82"),
        "/crm/v3/objects/companies/batch/read" => one(
            "81",
            json!({"name": "株式会社ひかり精工", "domain": "hikari-seiko.example.jp", "phone": "+81 3-1234-5678", "city": "杉並区"}),
        ),
        "/crm/v3/objects/contacts/batch/read" => one(
            "82",
            json!({"lastname": "星野", "firstname": "大樹", "email": "hoshino@hikari-seiko.example.jp", "mobilephone": "09012345678"}),
        ),
        "/crm/v3/owners/601" => {
            json!({"id": "601", "lastName": "月岡", "firstName": "進", "email": "tsukioka@f-a-c.co.jp"})
        }
        "/crm/v3/objects/notes" => json!({"id": "n-1"}),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    if method != "GET" && !path.ends_with("/batch/read") && path != "/chat/completions" {
        s.writes.push((method, path, body));
    }
    Json(v).into_response()
}

struct Borrowed {
    k: Kit,
    seen: Shared,
    base: String,
    hs: Arc<HubSpotClient>,
    zoom: Zoom,
}

async fn borrowed() -> Borrowed {
    let k = kit().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Shared::default();
    seen.lock().unwrap().base = base.clone();
    let router = Router::new().fallback(fake).with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let ms = Duration::from_millis(1);
    let options = ClientOptions {
        timeout: Duration::from_secs(5),
        max_retries: 0,
        retry_base_delay: ms,
        search_min_interval: ms,
        rate_limited_min_wait: ms,
    };
    let hs = Arc::new(HubSpotClient::new("fake-key".into(), &base, options).unwrap());
    let zoom = Zoom::for_test(&base);
    Borrowed {
        k,
        seen,
        base,
        hs,
        zoom,
    }
}

impl Borrowed {
    async fn collect(&self) -> Result<(), String> {
        let recs = [Part::Deal, Part::Regular].map(|p| {
            let rec = Rec {
                uuid: format!("rec-{p:?}=="),
                starts_at: "2027-01-06T14:00".into(),
            };
            (p, rec)
        });
        let recs = BTreeMap::from(recs);
        let b = recording::collect(&self.hs, &self.zoom, &penv(), SOURCE, COMPANY, recs).await?;
        recording::save_borrow(&self.k.audit, DEAL, b, BOSS).await
    }
    async fn read(&self, part: Part) -> String {
        recording::read_part(&self.k.audit, &self.zoom, &penv(), DEAL, part, BOSS)
            .await
            .unwrap();
        self.text(part).await
    }
    async fn text(&self, part: Part) -> String {
        (recording::load_text(&self.k.audit, DEAL, part).await)
            .unwrap()
            .unwrap()
            .text
    }
    async fn ok(&self, part: Part) {
        let h = recording::hash(&self.text(part).await);
        recording::set_ok(&self.k.audit, DEAL, part, &h, true, BOSS)
            .await
            .unwrap();
    }
    async fn make(&self, part: Part) -> recording::Made {
        recording::start(&self.k.audit, DEAL, part, BOSS)
            .await
            .unwrap();
        let mm = MiniMax::for_test(&self.base);
        recording::make(&self.k.audit, &mm, DEAL, part, BOSS).await;
        (recording::load_made(&self.k.audit, DEAL, part).await)
            .unwrap()
            .unwrap()
    }
    /// 本物の外へ出す所につないだ門
    fn real_gate(&self) -> Gate {
        let mut state =
            crate::handlers::admin::contract_tests::test_state(Some(self.k.audit.clone()));
        Arc::get_mut(&mut state).unwrap().hubspot = Some(self.hs.clone());
        Gate::with_env(&state, penv())
    }
}

fn clean(text: &str) {
    for s in SECRETS {
        assert!(!text.contains(s), "「{s}」が残っている: {text}");
    }
}

fn word(from: &str) -> Word {
    Word {
        from: from.into(),
        to: "（伏せた言葉）".into(),
        source: String::new(),
        off: false,
    }
}

#[test]
fn 書き方が違っても見つけて_そこだけ置き換える() {
    let w = |s: &str| vec![word(s)];
    for (from, text) in [
        ("株式会社ひかり精工", "ひかり精工の件"),
        ("ひかり精工", "（株）ヒカリ 精工さま"),
        ("ひかり精工", "ﾋｶﾘ精工"),
        ("ひかり精工", "ひかり\n精工"),
        ("ひかり精工", "<p>ひかり<b>精工</b></p>"),
        ("ガイア商会", "ｶﾞｲｱ商会"),
        ("A&B工業", "<p>a&amp;b工業</p>"),
        ("高崎 太郎", "髙﨑太郎"),
        ("090-1234-5678", "+81 90 1234 5678"),
        ("09012345678", "０９０ー１２３４ー５６７８"),
        ("Hikari", "ＨＩＫＡＲＩ"),
    ] {
        assert!(words::remains(text, &w(from)), "{from} / {text}");
    }
    for (from, text) in [
        ("ひかり精工", "光がきれいな工場"),
        ("株式会社ひかり精工", "株式会社架空運輸"),
        ("090-1234-5678", "予算は 1234 円、5678 円"),
        // 短すぎる言葉は使わない
        ("林", "森林の仕事"),
        ("12", "12 名"),
    ] {
        assert!(!words::remains(text, &w(from)), "{from} / {text}");
    }
    let off = vec![Word {
        off: true,
        ..word("ひかり精工")
    }];
    assert!(!words::remains("ひかり精工", &off));
    assert_eq!(
        words::replace("では、ヒカリ 精工の求人を。", &w("ひかり精工")),
        "では、（伏せた言葉）の求人を。"
    );
    // 1 字の姓は「さん」などの付いた形だけ
    let lin: Vec<Word> = words::name_forms("林 進").iter().map(|f| word(f)).collect();
    assert!(words::remains("林さんへ", &lin) && !words::remains("森林", &lin));
    assert_eq!(words::name_forms("星野大樹"), ["星野大樹", "星野", "大樹"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn 元の取引の名前_拠点_メール_電話を全部集め_短い言葉は人に見せる() {
    let b = borrowed().await;
    b.collect().await.unwrap();
    let got = recording::load(&b.k.audit, DEAL).await.unwrap().unwrap();
    for t in [
        "雪村です",
        "ゆきむらと申します",
        "森さんに確かめます",
        "本条と申します",
        "ほしの",
        "千早",
        "青葉製作所の件",
        "若草センター",
        "白波センター",
        "list@one.example.jp",
        "ai@two.example.jp",
        "seikyu@three.example.jp",
        "keiri@four.example.jp",
        "b@five.example.jp",
        "c@six.example.jp",
        "sign@seven.example.jp",
        "0398765432",
        "045-987-6543",
        "0120111222",
        "架空県架空市9-8",
        "かくうけんみどりまち",
    ] {
        assert!(words::remains(t, &got.words), "{t}: {:?}", got.words);
    }
    // 組が違う人は、別の「お客様〇」になる
    let to = |w: &str| got.words.iter().find(|x| x.from == w).unwrap().to.clone();
    assert_eq!(to("星野"), "お客様A");
    assert_eq!(to("雪村"), to("ユキムラ"));
    assert!(to("雪村") != to("星野") && to("雪村") != to("本条"));
    // 機械では探せない言葉は、出どころを付けて残す
    for s in [
        "森（取引の決裁者名）",
        "要（取引の代表者名）",
        "AB（取引の担当者名）",
        "受付（取引の電話）",
    ] {
        assert!(got.short.iter().any(|x| x == s), "{s}: {:?}", got.short);
    }
    // 「本社」「不明」は、元の顧客を表さないので「使わない」から始める
    for w in ["本社", "不明"] {
        assert!(got.words.iter().any(|x| x.from == w && x.off), "{w}");
    }
    // HubSpot で見つからない弊社の人は、知らせる
    assert!(got.notes.iter().any(|n| n.contains("見つからない人")));
}

#[test]
fn 電話の欄にいくつあっても分ける() {
    let p = words::phones;
    assert_eq!(p("03 1234 5678"), ["03 1234 5678"]);
    assert_eq!(p("+81 3-1234-5678"), ["3-1234-5678"]);
    assert_eq!(
        p("03-1234-5678 090-1234-5678"),
        ["03-1234-5678", "090-1234-5678"]
    );
    assert!(p(" ").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn 全部消すと言葉の一覧も残らない_スイッチが切でも_一覧から外しても() {
    let b = borrowed().await;
    let a = &b.k.audit;
    let fill = || async {
        b.collect().await.unwrap();
        b.read(Part::Deal).await;
        b.ok(Part::Deal).await;
        b.make(Part::Deal).await;
        assert_eq!(recording::left(a).await.unwrap(), [DEAL]);
    };
    // スイッチが切でも、残っている取引が分かり、消せる。中身は返さない
    fill().await;
    let off = app(&b.k, || {
        PracticeEnv::from_values(None, None, None, None, Some(BOSS))
    });
    let c = login(&off, BOSS).await;
    let (_, v) = send(&off, "GET", "", &c, false, Value::Null).await;
    assert_eq!(v["borrowed"], json!([DEAL]));
    clean(&v.to_string());
    let body = json!({ "deal_id": DEAL });
    let (s, v) = send(&off, "POST", "/recordings/clear", &c, true, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(recording::load(a, DEAL).await.unwrap().is_some());
    let (s, v) = send(&off, "POST", "/recordings/forget", &c, true, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    clean(&v.to_string());
    assert!(recording::left(a).await.unwrap().is_empty());
    // 一覧から外すと、一緒に消える
    fill().await;
    let on = app(&b.k, penv);
    let c = login(&on, BOSS).await;
    let (s, v) = send(&on, "POST", "/deals/remove", &c, true, body).await;
    assert_eq!((s, &v["borrowed"]), (StatusCode::OK, &json!([])), "{v}");
    assert!(recording::load(a, DEAL).await.unwrap().is_none());
    assert!(recording::load_text(a, DEAL, Part::Deal)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn 借りた録画からメモを作って付けるまで_元の言葉は残らず_元の取引には書かない() {
    let b = borrowed().await;
    b.collect().await.unwrap();
    for part in [Part::Deal, Part::Regular] {
        let t = b.read(part).await;
        clean(&t);
        assert!(t.contains("お客様A: はい、架空運輸の"), "{t}");
        assert!(t.contains("予算は月30万円"), "ほかの文は変えない: {t}");
        // 参加者の一覧に無い話し手も、名前が残らない
        assert!(t.contains("話者A: 横から失礼します"), "{t}");
        // OK の前は使えない
        let e = recording::start(&b.k.audit, DEAL, part, BOSS)
            .await
            .unwrap_err();
        assert!(e.contains("OK"), "{e}");
        b.ok(part).await;
    }
    let note = b.make(Part::Deal).await;
    assert_eq!(note.state, MakeState::Done, "{}", note.error);
    let mtg = b.make(Part::Regular).await;
    assert_eq!(mtg.state, MakeState::Done, "{}", mtg.error);
    assert!(mtg.lines.iter().any(|l| l.contains("宿題: 写真を送る")));
    for m in [&note, &mtg] {
        clean(&format!("{}{}", m.html, m.lines.join("\n")));
    }
    for p in &b.seen.lock().unwrap().prompts {
        clean(p);
    }
    // 商談メモは「商談の実施」の証拠として読める形
    let read = crate::flow::drafts::bpo_outcome::parse_note("n", &note.html, None).unwrap();
    assert_eq!(
        read.at.unwrap().format("%Y-%m-%dT%H:%M").to_string(),
        "2027-01-06T14:00"
    );

    let (name, act) = recording::note_act(&b.k.audit, DEAL).await.unwrap();
    let g = b.real_gate();
    for _ in 0..2 {
        let r = g.run(DEAL, &name, act.clone(), BOSS).await.unwrap();
        assert_eq!(r.action.state, FlowActionState::Done, "{r:?}");
    }
    // 書いたのは、練習の取引に付けたメモ 1 つだけ。元の取引・Zoom には 0 回
    let seen = b.seen.lock().unwrap();
    assert_eq!(seen.writes.len(), 1, "{:?}", seen.writes);
    let (method, path, body) = &seen.writes[0];
    assert_eq!(
        (method.as_str(), path.as_str()),
        ("POST", "/crm/v3/objects/notes")
    );
    assert_eq!(body["associations"].as_array().unwrap().len(), 1);
    assert_eq!(body["associations"][0]["to"]["id"], DEAL);
    clean(&body.to_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn 元の言葉の入った動作は_どの欄でも止まり_記録にも残らない() {
    let b = borrowed().await;
    b.collect().await.unwrap();
    let g = b.k.gate(penv());
    let bad = "ヒカリ 精工の件";
    let mut acts = Vec::new();
    for subject in [true, false] {
        let mut m = mail(&[CUSTOMER], &[], &[]);
        if let Act::Mail {
            subject: s, body, ..
        } = &mut m
        {
            *(if subject { s } else { body }) = bad.into();
        }
        acts.push(m);
        let mut e = event(BOSS, &[CUSTOMER]);
        if let Act::Event { title, body, .. } = &mut e {
            *(if subject { title } else { body }) = bad.into();
        }
        acts.push(e);
    }
    let mut m = meeting(BOSS, &[]);
    if let Act::Meeting { topic, .. } = &mut m {
        *topic = "星野様 ご商談".into();
    }
    acts.push(m);
    acts.push(Act::Note {
        html: "<p>ひかり<b>精工</b></p>".into(),
        at: "2027-01-06T05:00:00Z".into(),
    });
    acts.push(Act::Frame {
        applicant: None,
        stage: None,
        values: BTreeMap::from([("bpo_16".into(), Some("携帯 090 1234 5678".into()))]),
    });
    let mut c = change("consultant", "501");
    if let Act::HubSpotWrite(v) = &mut c {
        v[0].to_text = "月岡 進".into();
    }
    acts.push(c);
    // 取引を作る動作は、名前と値の両方を見る
    for (name, plan) in [(bad, "架空プラン"), ("", bad)] {
        acts.push(Act::NewDeal(NewDeal {
            kind: NewKind::Delivery,
            name: format!("【練習】納品_架空運輸{name}"),
            values: BTreeMap::from([
                ("company_name".into(), "【練習】架空運輸".into()),
                ("contract_plan".into(), plan.into()),
            ]),
            companies: vec!["9101".into()],
            contacts: vec!["9201".into()],
            deals: vec![DEAL.into()],
        }));
    }
    for a in acts {
        b.k.stops(&g, DEAL, a, "元の顧客の言葉が残っています").await;
    }
    // 断った記録は残るが、元の言葉は入らない
    let log = b.k.log().await;
    assert_eq!(log.len(), 10);
    for l in &log {
        clean(&format!("{}{}{}", l.to, l.summary, l.result));
        assert!(!l.summary.contains("090 1234"), "{}", l.summary);
    }
    // 元の言葉が無ければ通る
    let r = g.run(DEAL, "ok", mail(&[CUSTOMER], &[], &[]), BOSS).await;
    assert_eq!(r.unwrap().action.state, FlowActionState::Done);
    // 文を消した後も止める
    recording::clear(&b.k.audit, DEAL).await.unwrap();
    let mut m = mail(&[CUSTOMER], &[], &[]);
    if let Act::Mail { body, .. } = &mut m {
        *body = bad.into();
    }
    assert!(g.run(DEAL, "after", m, BOSS).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn 元の取引と_読めない一覧は止める() {
    let b = borrowed().await;
    b.collect().await.unwrap();
    super::store::add(&b.k.audit, SOURCE, BOSS).await.unwrap();
    let g = b.k.gate(penv());
    let m = || mail(&[CUSTOMER], &[], &[]);
    b.k.stops(&g, SOURCE, m(), "元の取引").await;
    // ほかの練習の取引の一覧が壊れていても止める
    b.k.set("practice_words:7009", "こわれた値");
    b.k.stops(&g, DEAL, m(), "一覧を読めないため").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn 文や言葉を変えると_ok_は消える() {
    let b = borrowed().await;
    b.collect().await.unwrap();
    b.read(Part::Deal).await;
    let a = &b.k.audit;
    // 読んだ文と違う要約値では付かない
    assert!(recording::set_ok(a, DEAL, Part::Deal, "ちがう", true, BOSS)
        .await
        .is_err());
    b.ok(Part::Deal).await;
    assert!(recording::approved(a, DEAL, Part::Deal).await.is_ok());
    // 聞き間違いを足すと、もう置き換えた文にも効き、OK と作ったメモが消える
    assert_eq!(b.make(Part::Deal).await.state, MakeState::Done);
    recording::edit_words(a, DEAL, Some(("配送の方", "")), None, BOSS)
        .await
        .unwrap();
    assert!(!b.text(Part::Deal).await.contains("配送の方"));
    assert!(recording::load_made(a, DEAL, Part::Deal)
        .await
        .unwrap()
        .is_none());
    assert!(recording::approved(a, DEAL, Part::Deal).await.is_err());
    // 練習の会社名に入る言葉を足そうとしたら断る (練習の文まで全部止まるため)
    assert!(
        recording::edit_words(a, DEAL, Some(("運輸", "")), None, BOSS)
            .await
            .is_err()
    );
    // 言葉を外したら、読み直しになる
    recording::edit_words(a, DEAL, None, Some(("配送の方", true)), BOSS)
        .await
        .unwrap();
    assert!(recording::load_text(a, DEAL, Part::Deal)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn 言葉を集め切れない_作った文に元の言葉があるときは_残さない() {
    let b = borrowed().await;
    b.seen.lock().unwrap().down = true;
    assert!(b.collect().await.is_err());
    assert!(recording::load(&b.k.audit, DEAL).await.unwrap().is_none());

    b.seen.lock().unwrap().down = false;
    b.collect().await.unwrap();
    b.read(Part::Deal).await;
    b.ok(Part::Deal).await;
    b.seen.lock().unwrap().ai_says = "（星野）".into();
    let m = b.make(Part::Deal).await;
    assert_eq!(m.state, MakeState::Failed);
    assert!(m.error.contains("元の顧客の言葉"), "{}", m.error);
    assert!(m.html.is_empty() && m.lines.is_empty());
    assert!(recording::note_act(&b.k.audit, DEAL).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn スイッチが切なら_録画の口は何も読まない() {
    let b = borrowed().await;
    let app = app(&b.k, || {
        PracticeEnv::from_values(None, None, None, None, Some(BOSS))
    });
    let c = login(&app, BOSS).await;
    let body = json!({
        "deal_id": DEAL, "source_deal": SOURCE, "part": "deal", "from": "架空", "ok": true,
        "recs": [{"part": "deal", "uuid": "rec==", "starts_at": "2027-01-06T14:00"}]
    });
    for p in ["", "/words", "/read", "/ok", "/make", "/note"] {
        let path = format!("/recordings{p}");
        let (s, v) = send(&app, "POST", &path, &c, true, body.clone()).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{p}");
        assert!(v["message"].as_str().unwrap().contains("スイッチ"), "{v}");
    }
    let path = format!("/recordings?deal_id={DEAL}");
    let (s, _) = send(&app, "GET", &path, &c, false, Value::Null).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(b.seen.lock().unwrap().reads, 0);
}
