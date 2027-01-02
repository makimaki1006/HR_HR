use super::site::{crawl_delay, links, read_site, GAP, MAX_CANDIDATES as PER_SITE, UA_TOKEN};
use super::*;
use crate::flow::drafts::meeting_prep::{Fetched, Raw};
use axum::extract::Path;
use axum::routing::post;
use axum::Router;

fn page(url: &str, html: &str) -> Page {
    Page {
        url: url.into(),
        text: meeting_prep::html_to_text(html),
        html: html.into(),
    }
}

fn found(html: &str) -> Vec<(String, String)> {
    site::candidates(&[page("https://example.co.jp/", html)], "架空工業", None)
        .into_iter()
        .map(|c| (c.phone, c.from))
        .collect()
}

#[test]
fn 番号を拾いfaxと携帯とただの数字は拾わない() {
    let one = |html: &str| -> Vec<String> { found(html).into_iter().map(|(p, _)| p).collect() };
    for (html, want) in [
        (
            "<p>TEL:03-0000-0001 FAX:03-0000-0002</p>",
            &["03-0000-0001"][..],
        ),
        (
            "<p>TEL 03-0000-0001（FAX 03-0000-0002）</p>",
            &["03-0000-0001"],
        ),
        ("<td>FAX</td><td>03-0000-0002</td>", &[]),
        (
            "<td>電話番号</td><td>０３－００００－０００１</td>",
            &["03-0000-0001"],
        ),
        ("<p>TEL/FAX 03-0000-0001</p>", &["03-0000-0001"]),
        ("<p>03-0000-0002 (FAX)</p>", &[]),
        ("<p>電話 (03)0000-0001</p>", &["(03)0000-0001"]),
        ("<p>Tel. +81-3-0000-0001</p>", &["03-0000-0001"]),
        ("<p>TEL 0300000001</p>", &["0300000001"]),
        ("<p>電話 06ー0000ー0001</p>", &["06-0000-0001"]),
        // 携帯・法人番号・日付・郵便番号・口座の番号
        ("<p>090-0000-0001</p>", &[]),
        ("<p>法人番号 0123456789012</p>", &[]),
        ("<p>登録番号 03-0000-0001-9</p>", &[]),
        ("<p>〒012-3456 2026.01.02</p>", &[]),
        ("<p>0570-000-000</p>", &[]),
    ] {
        assert_eq!(one(html), want, "{html}");
    }
}

#[test]
fn 代表を先に出し採用の窓口とフリーダイヤルは後ろにする() {
    let got = found(
        "<p>採用のお問い合わせ 電話 03-0000-0003</p>\
         <p>フリーダイヤル 0120-000-001</p><p>工場</p><p>TEL 03-0000-0002</p><hr>\
         <p>本社</p><p>東京都</p><p>TEL 03-0000-0001（代表）</p>",
    );
    assert_eq!(got.len(), PER_SITE);
    assert_eq!(got[0].0, "03-0000-0001");
    assert!(got[0].1.contains("代表・本社"), "{}", got[0].1);
    assert_eq!(got[1].0, "03-0000-0002");
}

#[test]
fn 会社名と所在地が合うかを分ける() {
    use PhoneMatch::{No, Partly, Unknown, Yes};
    let texts = ["株式会社 架空工業", "神奈川県横浜市鶴見区大黒町1-1"];
    let name = |n: &str| match_name(n, &texts);
    assert_eq!(name("架空工業株式会社"), Yes);
    assert_eq!(name("架空工業株式会社 大阪支店"), Partly);
    assert_eq!(name("別会社株式会社"), No);
    assert_eq!(match_name("架空工業", &[""]), Unknown);
    let address = |a: &str| match_address(area(a).as_ref(), &texts);
    assert_eq!(address("神奈川県横浜市鶴見区大黒町１－１"), Yes);
    assert_eq!(address("横浜市鶴見区別町2"), Partly);
    assert_eq!(address("大阪府堺市堺区1"), No);
    assert_eq!(address(""), Unknown);
    assert_eq!(
        match_address(area("大阪府堺市堺区1").as_ref(), &[""]),
        Unknown
    );
}

#[test]
fn つながるページは同じサイトの会社概要を先に選ぶ() {
    let p = page(
        "https://www.example.co.jp/",
        r##"<a href="/contact/">お問い合わせ</a><a href='/news/1'>お知らせ</a>
        <a href="https://other.example.com/company/">会社概要</a>
        <a href="/company/outline.html#map"><span>会社概要</span></a>
        <a href="https://example.co.jp/access">アクセス</a><a href="#top">会社概要</a>
        <a href="mailto:a@example.co.jp">お問い合わせ</a>"##,
    );
    let got: Vec<String> = links(&p, &[]).iter().map(|u| u.to_string()).collect();
    assert_eq!(
        got,
        [
            "https://www.example.co.jp/company/outline.html",
            "https://www.example.co.jp/contact/"
        ]
    );
}

#[test]
fn crawl_delayは全員向けと自分向けだけを見る() {
    let d = |s: &str| crawl_delay(s).map(|d| d.as_secs());
    assert_eq!(d("User-agent: *\nCrawl-delay: 10\n"), Some(10));
    assert_eq!(d("User-agent: otherbot\nCrawl-delay: 30\n"), None);
    assert_eq!(d("User-agent: a\nUser-agent: *\nCrawl-delay: 5"), Some(5));
    assert_eq!(
        d("User-agent: HRHR-PhoneCandidates\nCrawl-delay: 60"),
        Some(60)
    );
    assert_eq!(d("User-agent: *\nDisallow: /\nCrawl-delay: x"), None);
}

/// 決まった返事をする偽のサイト。読んだ時刻も残す
struct FakeNet {
    pages: Vec<(&'static str, u16, &'static str)>,
    hits: Mutex<Vec<(String, tokio::time::Instant)>>,
}

impl FakeNet {
    fn new(pages: &[(&'static str, u16, &'static str)]) -> Self {
        Self {
            pages: pages.to_vec(),
            hits: Mutex::default(),
        }
    }
    fn hits(&self) -> Vec<String> {
        let h = self.hits.lock().unwrap();
        h.iter().map(|(u, _)| u.clone()).collect()
    }
}

impl Fetcher for FakeNet {
    fn get<'a>(&'a self, url: &'a reqwest::Url, _max: usize) -> Fetched<'a> {
        Box::pin(async move {
            let now = tokio::time::Instant::now();
            self.hits.lock().unwrap().push((url.to_string(), now));
            let hit = self.pages.iter().find(|p| p.0 == url.as_str());
            let (status, body) = hit.map_or((404, ""), |p| (p.1, p.2));
            Ok(Raw {
                status,
                content_type: Some("text/html; charset=utf-8".into()),
                location: None,
                bytes: body.as_bytes().to_vec(),
            })
        })
    }
    fn token(&self) -> &str {
        UA_TOKEN
    }
}

fn url(s: &str) -> reqwest::Url {
    s.parse().unwrap()
}

#[tokio::test(start_paused = true)]
async fn 同じサイトは間を空けてrobotsは1回だけ読む() {
    let net = FakeNet::new(&[
        (
            "https://example.co.jp/robots.txt",
            200,
            "User-agent: *\nDisallow: /contact\n",
        ),
        (
            "https://example.co.jp/",
            200,
            r#"<a href="/company">会社概要</a><a href="/contact">お問い合わせ</a>"#,
        ),
        (
            "https://example.co.jp/company",
            200,
            "<p>TEL 03-0000-0001</p>",
        ),
        (
            "https://example.co.jp/contact",
            200,
            "<p>TEL 03-0000-0009</p>",
        ),
    ]);
    let pages = read_site(&[url("https://example.co.jp/")], &[], &net)
        .await
        .unwrap();
    assert_eq!(pages.len(), 2);
    // robots.txt で断られた問い合わせのページは読まない
    assert_eq!(
        net.hits(),
        [
            "https://example.co.jp/robots.txt",
            "https://example.co.jp/",
            "https://example.co.jp/company"
        ]
    );
    let hits = net.hits.lock().unwrap();
    assert!(hits.windows(2).all(|w| w[1].1 - w[0].1 >= GAP));
}

#[tokio::test(start_paused = true)]
async fn 断られたサイトと間隔の長いサイトは読み進めない() {
    let no = FakeNet::new(&[
        (
            "https://example.co.jp/robots.txt",
            200,
            "User-agent: *\nDisallow: /\n",
        ),
        ("https://example.co.jp/", 200, "<p>TEL 03-0000-0001</p>"),
    ]);
    let u = [url("https://example.co.jp/")];
    let e = read_site(&u, &[], &no).await.err().unwrap();
    assert!(e.contains("robots.txt"), "{e}");
    assert_eq!(no.hits().len(), 1);

    let slow = FakeNet::new(&[
        (
            "https://example.co.jp/robots.txt",
            200,
            "User-agent: *\nCrawl-delay: 30\n",
        ),
        (
            "https://example.co.jp/",
            200,
            r#"<a href="/company">会社概要</a>"#,
        ),
    ]);
    assert_eq!(read_site(&u, &[], &slow).await.unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// HubSpot の中の番号と、対象の会社
// ---------------------------------------------------------------------------

struct Hs {
    deals: Vec<Value>,
    companies: Vec<Value>,
    contacts: Vec<Value>,
    /// (元の種類, 先の種類, 元の ID, 先の ID)
    links: Vec<(&'static str, &'static str, &'static str, &'static str)>,
    searches: Mutex<Vec<Value>>,
}

async fn client(hs: Arc<Hs>) -> HubSpotClient {
    use axum::extract::Path;
    let s = hs.clone();
    let search = move |Path(object): Path<String>, Json(b): Json<Value>| async move {
        s.searches.lock().unwrap().push(b.clone());
        let f = b["filterGroups"][0]["filters"].clone();
        let hit: Vec<Value> = if object == "deals" {
            let after: u64 = f[4]["value"].as_str().unwrap().parse().unwrap();
            let id = |d: &&Value| d["id"].as_str().unwrap().parse::<u64>().unwrap() > after;
            s.deals.iter().filter(id).cloned().collect()
        } else {
            let want = f[0]["values"].as_array().unwrap();
            let same = |c: &&Value| want.contains(&c["properties"][HOUJIN]);
            let phone = |c: &&Value| c["properties"]["phone"].is_string();
            (s.companies.iter().filter(same).filter(phone).cloned()).collect()
        };
        Json(json!({ "total": hit.len(), "results": hit }))
    };
    let s = hs.clone();
    let assoc = move |Path((from, to)): Path<(String, String)>, Json(b): Json<Value>| async move {
        let of = |id: &Value| {
            let to: Vec<Value> = (s.links.iter())
                .filter(|l| l.0 == from && l.1 == to && id == l.2)
                .map(|l| json!({ "toObjectId": l.3.parse::<u64>().unwrap(), "associationTypes": [] }))
                .collect();
            json!({ "from": { "id": id }, "to": to })
        };
        let ids = b["inputs"].as_array().unwrap();
        Json(json!({ "results": ids.iter().map(|i| of(&i["id"])).collect::<Vec<_>>() }))
    };
    let read = move |Path(object): Path<String>, Json(b): Json<Value>| async move {
        let all = match object.as_str() {
            "deals" => &hs.deals,
            "contacts" => &hs.contacts,
            _ => &hs.companies,
        };
        // SalesNow の項目は読まない
        assert!(!b["properties"].to_string().contains("sn_"), "{b}");
        let ids = b["inputs"].as_array().unwrap();
        let hit = |c: &&Value| ids.iter().any(|i| i["id"] == c["id"]);
        Json(json!({ "results": all.iter().filter(hit).collect::<Vec<_>>() }))
    };
    let app = axum::Router::new()
        .route(
            "/crm/v3/objects/{object}/search",
            axum::routing::post(search),
        )
        .route(
            "/crm/v4/associations/{from}/{to}/batch/read",
            axum::routing::post(assoc),
        )
        .route(
            "/crm/v3/objects/{object}/batch/read",
            axum::routing::post(read),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let ms = Duration::from_millis(1);
    let opts = crate::hubspot::ClientOptions {
        timeout: Duration::from_secs(3),
        max_retries: 0,
        retry_base_delay: ms,
        search_min_interval: ms,
        rate_limited_min_wait: ms,
    };
    HubSpotClient::new("test-token".into(), &format!("http://{addr}"), opts).unwrap()
}

fn rec(id: &str, props: Value) -> Value {
    json!({ "id": id, "properties": props })
}

#[tokio::test]
async fn hubspotの中の番号を先に出し_無い会社だけサイトを待つ() {
    let site = "https://example.co.jp/";
    let hs = Arc::new(Hs {
        deals: vec![
            rec("1", json!({ "dealname": "甲の取引" })),
            rec("2", json!({ "dealname": "乙の取引" })),
            rec("3", json!({ "dealname": "丙の取引" })),
            rec("4", json!({ "dealname": "丁の取引" })),
            rec("5", json!({ "dealname": "戊の取引" })),
            // 対象のステージではない、ほかの取引
            rec(
                "91",
                json!({ "dealname": "前の契約", "company_name": "甲工業株式会社", "dennwa": "0720000001",
                "bpo_29": "090-0000-0001", "head_office_address": "大阪府堺市堺区架空町9" }),
            ),
        ],
        companies: vec![
            rec(
                "11",
                json!({ "name": "甲工業株式会社", "website": site, "rikulogi_honnsyajuusyo": "大阪府堺市堺区架空町1" }),
            ),
            rec(
                "12",
                json!({ "name": "乙商事", "website": site, (HOUJIN): "1234567890123" }),
            ),
            rec("13", json!({ "name": "丙運輸", "website": site })),
            rec(
                "14",
                json!({ "name": "丁製作", "domain": "jobs.example.com" }),
            ),
            rec("15", json!({ "name": "戊食品", "phone": "03-0000-0005" })),
            rec(
                "22",
                json!({ "name": "乙商事 東京支店", "phone": "03-0000-0002", (HOUJIN): "1234567890123" }),
            ),
        ],
        contacts: vec![
            rec(
                "31",
                json!({ "phone": "03-0000-0003", "company": "丙運輸株式会社" }),
            ),
            rec("32", json!({ "phone": "080-1111-0003" })),
        ],
        links: vec![
            ("deals", "companies", "1", "11"),
            ("deals", "companies", "2", "12"),
            ("deals", "companies", "3", "13"),
            ("deals", "companies", "4", "14"),
            ("deals", "companies", "5", "15"),
            ("companies", "deals", "11", "91"),
            ("companies", "deals", "11", "1"),
            ("companies", "contacts", "13", "31"),
            ("companies", "contacts", "13", "32"),
        ],
        searches: Mutex::default(),
    });
    let c = client(hs.clone()).await;
    let mut deals = deals_without_phone(&c, 0).await.unwrap();
    assert_eq!(deals[0].0, "91", "新しい順");
    deals.retain(|d| d.0 != "91");
    let list = targets(&c, &deals, &["jobs.example.com".into()])
        .await
        .unwrap();
    // 番号のある会社 (戊) は入らない
    let ids: Vec<&str> = list.iter().map(|t| t.company_id.as_str()).collect();
    assert_eq!(ids, ["14", "13", "12", "11"]);
    assert!(list[0].urls.is_empty(), "求人媒体のサイトは読まない");

    let known = known_phones(&c, &list).await.unwrap();
    let row = |i: usize| row_of(&list[i], known.get(&list[i].company_id).cloned());
    // ほかの取引: 携帯は出さず、会社名と所在地が合う
    let a = row(3);
    assert_eq!(a.state, PhoneRowState::Found);
    assert_eq!(a.candidates.len(), 1);
    let x = &a.candidates[0];
    assert_eq!(
        (x.phone.as_str(), x.source),
        ("0720000001", PhoneSource::Deal)
    );
    assert_eq!((x.name, x.address), (PhoneMatch::Yes, PhoneMatch::Yes));
    assert_eq!(x.branch, PhoneMatch::Yes);
    assert!(x.from.contains("前の契約") && x.url.contains("/91"));
    // コンタクト・同じ法人番号の会社
    let b = row(1);
    assert_eq!(b.candidates.len(), 1);
    assert_eq!(b.candidates[0].source, PhoneSource::Contact);
    assert_eq!(row(2).candidates[0].source, PhoneSource::SameHoujin);
    assert_eq!(row(0).state, PhoneRowState::ByHand);

    let first = hs.searches.lock().unwrap()[0].to_string();
    for part in ["dennwa", "bpo_29", "NOT_HAS_PROPERTY", "createdate"] {
        assert!(first.contains(part), "{part}");
    }
}

#[tokio::test(start_paused = true)]
async fn サイトは1社ずつ読み_読めない所は見つからないにする() {
    let t = |id: &str, name: &str, site: &str| Target {
        company_id: id.into(),
        name: name.into(),
        address: "大阪府堺市堺区架空町1".into(),
        houjin: String::new(),
        deal_id: "9".into(),
        deal_name: "取引".into(),
        urls: vec![url(site)],
    };
    let net = FakeNet::new(&[
        (
            "https://a.example.com/",
            200,
            "<p>架空工業株式会社</p><p>大阪府堺市堺区架空町1</p><p>TEL 072-000-0001</p>",
        ),
        (
            "https://b.example.com/",
            200,
            "<p>見本運輸</p><p>準備中</p>",
        ),
        ("https://c.example.com/", 503, ""),
        (
            "https://d.example.com/",
            200,
            "<p>別の名前</p><p>TEL 072-000-0004</p>",
        ),
    ]);
    let got = Mutex::new(Vec::new());
    read_sites(
        vec![
            t("1", "架空工業株式会社", "https://a.example.com/"),
            t("2", "見本運輸", "https://b.example.com/"),
            t("3", "三番", "https://c.example.com/"),
            t("4", "架空工業株式会社 堺支店", "https://www.a.example.com/"),
            t("5", "五番商店", "https://d.example.com/"),
        ],
        &[],
        &net,
        &|t, r| got.lock().unwrap().push((t.company_id.clone(), r)),
    )
    .await;
    let got = got.into_inner().unwrap();
    use PhoneRowState::{Found, NotFound};
    let states: Vec<_> = got.iter().map(|(_, r)| r.0).collect();
    assert_eq!(states, [Found, NotFound, NotFound, Found, Found]);
    let first = &got[0].1 .2[0];
    assert_eq!(first.phone, "072-000-0001");
    assert_eq!(first.url, "https://a.example.com/");
    assert_eq!(
        (first.name, first.address),
        (PhoneMatch::Yes, PhoneMatch::Yes)
    );
    // 拠点の名前までは合わない
    assert_eq!(got[3].1 .2[0].name, PhoneMatch::Partly);
    assert!(got[2].1 .1.contains("503"), "{}", got[2].1 .1);
    assert!(got[4].1 .1.contains("別の会社"), "{}", got[4].1 .1);
    // 同じサイトは 1 回だけ読む
    let hits = net.hits();
    let a = hits
        .iter()
        .filter(|u| u.ends_with("a.example.com/"))
        .count();
    assert_eq!(a, 1);
}

#[test]
fn 止めている間は押せない() {
    assert_eq!(SWITCH.mode_from(None), FlowSwitchMode::Off);
    assert_eq!(SWITCH.mode_from(Some("auto")), FlowSwitchMode::Off);
    assert_eq!(SWITCH.mode_from(Some("button")), FlowSwitchMode::Button);
}

#[test]
fn 拠点が違う番号を後ろにして分かるようにする() {
    use PhoneMatch::{No, Partly, Unknown, Yes};
    let deal = "架空工業株式会社＿大分営業所";
    for (other, want) in [
        ("架空工業株式会社＿大分営業所", Yes),
        ("架空工業株式会社＿岡山営業所", No),
        ("架空工業株式会社＿本社　人事課", Partly),
        ("架空工業株式会社", Partly),
    ] {
        assert_eq!(match_branch(deal, other), want, "{other}");
    }
    assert_eq!(match_branch("架空工業", "架空工業株式会社＿本社"), Yes);
    assert_eq!(match_branch("架空工業", deal), No);
    let c = |phone: &str, branch| PhoneCandidate {
        phone: phone.into(),
        source: PhoneSource::Deal,
        from: String::new(),
        url: String::new(),
        name: Yes,
        address: Unknown,
        branch,
    };
    let list = arrange(vec![
        c("03-0000-0001", No),
        c("0300000002", Partly),
        c("03-0000-0002", No),
        c("03-0000-0003", Yes),
    ]);
    let phones: Vec<&str> = list.iter().map(|c| c.phone.as_str()).collect();
    assert_eq!(phones, ["03-0000-0003", "0300000002", "03-0000-0001"]);
}
