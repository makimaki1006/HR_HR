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
    site::candidates(
        &[page("https://example.co.jp/", html)],
        "架空工業",
        None,
        "",
    )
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
        ("<p>電話 (03)0000-0001</p>", &["03-0000-0001"]),
        ("<p>Tel. +81-3-0000-0001</p>", &["03-0000-0001"]),
        ("<p>TEL 0300000001</p>", &["03-0000-0001"]),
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
    assert!(
        got[0].1.contains("代表・「本社」の見出しの下"),
        "{}",
        got[0].1
    );
    assert_eq!(got[1].0, "03-0000-0002");
}

/// 会社概要に本社・支店・グループ会社が並ぶページ。合うかは番号ごとに決まる
#[test]
fn サイトの番号は近くの拠点名と住所で決める() {
    use PhoneMatch::{No, Partly, Unknown, Yes};
    let html = "<h1>架空工業株式会社</h1><h2>会社概要</h2>\
        <p>本社</p><p>神奈川県横浜市鶴見区大黒町1-1</p><p>TEL 03-0000-0001 FAX 03-0000-0009</p>\
        <p>大阪支店</p><p>大阪府堺市堺区架空町2</p><p>TEL 03-0000-0002</p>\
        <p>直通 TEL 03-0000-0003</p>\
        <h2>グループ会社</h2><p>見本運輸株式会社</p><p>神奈川県横浜市鶴見区大黒町1-1</p><p>TEL 03-0000-0004</p>\
        <p>見本倉庫</p><p>神奈川県横浜市鶴見区大黒町1-1</p><p>TEL 03-0000-0005</p>";
    let here = area("神奈川県横浜市鶴見区大黒町1-1");
    let one = |deal: &str, phone: &str| {
        let p = Page {
            url: "https://example.co.jp/".into(),
            text: html
                .split(phone)
                .next()
                .map(|s| meeting_prep::html_to_text(&format!("{s}{phone}")))
                .unwrap(),
            html: String::new(),
        };
        let list = site::candidates(&[p], "架空工業株式会社", here.as_ref(), deal);
        let c = list.into_iter().find(|c| c.phone == phone);
        c.map(|c| (c.name, c.address, c.branch, c.from))
    };
    let get = |phone: &str| one("架空工業株式会社", phone).unwrap();
    let a = get("03-0000-0001");
    assert_eq!((a.0, a.1, a.2), (Yes, Yes, Yes), "{}", a.3);
    // 支店の番号に、本社の住所を当てない
    let b = get("03-0000-0002");
    assert_eq!((b.1, b.2), (No, No), "{}", b.3);
    assert!(b.3.contains("「大阪支店」の見出しの下"), "{}", b.3);
    let deal = "架空工業株式会社＿大阪支店";
    assert_eq!(one(deal, "03-0000-0002").unwrap().2, Yes);
    assert_eq!(one(deal, "03-0000-0001").unwrap().2, Partly);
    // 近くに何も書いていない番号は、決めない
    let p = page("https://example.co.jp/", html);
    let found = site::phones_for_test(&p, "架空工業株式会社", here.as_ref());
    let of = |phone: &str| found.iter().find(|c| c.0 == phone).unwrap();
    assert_eq!(of("03-0000-0003").1, (Unknown, Unknown, Unknown));
    // 別の会社の名前の下・グループ会社の見出しの下
    let d = of("03-0000-0004");
    assert_eq!(d.1 .0, No);
    assert!(
        d.2.contains("見本運輸株式会社") && d.2.contains("グループ会社"),
        "{}",
        d.2
    );
    let e = of("03-0000-0005");
    assert_eq!(e.1 .0, Unknown, "{}", e.2);
}

#[test]
fn 番号に区切りを入れる() {
    let f = |raw: &str| usable(raw).unwrap();
    for (raw, want) in [
        ("0312345678", "03-1234-5678"),
        ("０６－１２３４－５６７８", "06-1234-5678"),
        ("(045)123-4567", "045-123-4567"),
        ("0422201234", "0422-20-1234"),
        ("0471001234", "04-7100-1234"),
        ("0126721234", "01267-2-1234"),
        ("0120123456", "0120-123-456"),
        ("08001234567", "0800-123-4567"),
        ("05012345678", "050-1234-5678"),
        ("+81 3-1234-5678", "03-1234-5678"),
        // 表に無い頭は、元の区切りを使い、無ければ数字だけ
        ("072-000-0001", "072-000-0001"),
        ("0720000001", "0720000001"),
    ] {
        assert_eq!(f(raw), want, "{raw}");
    }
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

#[derive(Default)]
struct Hs {
    deals: Vec<Value>,
    companies: Vec<Value>,
    contacts: Vec<Value>,
    /// (元の種類, 先の種類, 元の ID, 先の ID)
    links: Vec<(&'static str, &'static str, &'static str, &'static str)>,
    /// 関連を返さない取引 (読めなかった)
    broken: Vec<&'static str>,
    searches: Mutex<Vec<Value>>,
}

async fn client(hs: Arc<Hs>) -> HubSpotClient {
    use axum::extract::Path;
    let s = hs.clone();
    let search = move |Path(object): Path<String>, Json(b): Json<Value>| async move {
        s.searches.lock().unwrap().push(b.clone());
        let f = b["filterGroups"][0]["filters"].clone();
        let hit: Vec<Value> = if b["filterGroups"].as_array().unwrap().len() == 4 {
            // 番号が付いている取引
            assert!(b.to_string().chars().count() < 3_000, "検索の本文の上限");
            let has = |d: &&Value| {
                (b["filterGroups"].as_array().unwrap().iter()).any(|g| {
                    let f = &g["filters"][0];
                    let v = &d["properties"][f["propertyName"].as_str().unwrap()];
                    f["values"].as_array().unwrap().contains(v)
                })
            };
            let hit: Vec<Value> = s.deals.iter().filter(has).cloned().collect();
            let from: usize = b["after"].as_str().map_or(0, |a| a.parse().unwrap());
            let page: Vec<&Value> = hit.iter().skip(from).take(200).collect();
            let mut out = json!({ "total": hit.len(), "results": page });
            if from + 200 < hit.len() {
                out["paging"] = json!({ "next": { "after": (from + 200).to_string() } });
            }
            return Json(out);
        } else if object == "deals" {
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
        let ok = |i: &&Value| to != "contacts" || !s.broken.iter().any(|b| i["id"] == *b);
        Json(json!({ "results": ids.iter().filter(ok).map(|i| of(&i["id"])).collect::<Vec<_>>() }))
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
            // 取引そのものに架電禁止の印がある
            rec(
                "6",
                json!({ "dealname": "己の取引", "bpo_3": "先方の希望" }),
            ),
            // 会社は違うが、丙のコンタクトと同じ番号にブロックの印がある
            rec(
                "92",
                json!({ "dealname": "別の会社", "tel_top": "0300000006", "bpo_4": "決裁者ブロック" }),
            ),
            // 対象のステージではない、ほかの取引
            rec(
                "91",
                json!({ "dealname": "前の契約", "company_name": "甲工業株式会社", "dennwa": "0720000001",
                "bpo_29": "090-0000-0001", "pipeline": "21596025", "dealstage": "1", "head_office_address": "大阪府堺市堺区架空町9" }),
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
            rec("16", json!({ "name": "己建設", "website": site })),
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
            rec("33", json!({ "phone": "03-0000-0006" })),
        ],
        links: vec![
            ("deals", "companies", "1", "11"),
            ("deals", "companies", "2", "12"),
            ("deals", "companies", "3", "13"),
            ("deals", "companies", "4", "14"),
            ("deals", "companies", "5", "15"),
            ("deals", "companies", "6", "16"),
            ("companies", "contacts", "13", "33"),
            ("companies", "deals", "11", "91"),
            ("companies", "deals", "11", "1"),
            ("companies", "contacts", "13", "31"),
            ("companies", "contacts", "13", "32"),
        ],
        ..Default::default()
    });
    let c = client(hs.clone()).await;
    let mut deals = deals_without_phone(&c, 0).await.unwrap();
    assert_eq!(deals[0].id, "92", "新しい順");
    deals.retain(|d| d.id.len() == 1);
    let Targets {
        list,
        stopped,
        unchecked,
    } = targets(&c, &deals, &["jobs.example.com".into()])
        .await
        .unwrap();
    assert_eq!((stopped, unchecked), (1, 0));
    // 番号のある会社 (戊) と、架電禁止の取引だけの会社 (己) は入らない
    let ids: Vec<&str> = list.iter().map(|t| t.company_id.as_str()).collect();
    assert_eq!(ids, ["14", "13", "12", "11"]);
    assert!(list[0].urls.is_empty(), "求人媒体のサイトは読まない");

    let no_call = crate::flow::rules::FlowConfig::default_rules().no_call_stages;
    let known = known_phones(&c, &list, &no_call).await.unwrap();
    let one = Dropped {
        blocked: 1,
        unsure: 0,
    };
    assert_eq!(known.dropped.len(), 1);
    assert_eq!(known.dropped["13"], one, "ブロックの印がある番号は外す");
    let row = |i: usize| {
        row_of(
            &list[i],
            known.phones.get(&list[i].company_id).cloned(),
            (known.dropped.get(&list[i].company_id).copied()).unwrap_or_default(),
        )
    };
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
    assert_eq!(x.branch, PhoneMatch::Unknown, "拠点の名前が無い");
    assert_eq!(x.notes, ["契約中の取引にある番号です"]);
    assert!(x.from.contains("前の契約") && x.url.contains("/91"));
    // コンタクト・同じ法人番号の会社
    let b = row(1);
    assert_eq!(b.candidates.len(), 1);
    assert_eq!(b.candidates[0].source, PhoneSource::Contact);
    assert_eq!(row(2).candidates[0].source, PhoneSource::SameHoujin);
    assert_eq!(row(0).state, PhoneRowState::ByHand);

    // 外した番号の注意は、ほかの候補が残る会社にも付く
    assert_eq!(b.notices, [DROPPED_BLOCKED]);
    let mut only = row_of(&list[0], None, one);
    assert_eq!(only.note, "読める会社のサイトの登録もありません");
    assert_eq!(only.notices, [DROPPED_BLOCKED]);
    // サイトを読んだ後も残り、重ならない
    for out in [Dropped::default(), one] {
        let read = site_result(&list[0], &Ok(vec![page("https://example.co.jp/", "")]));
        only.put_site(read, out);
        assert_eq!(only.state, PhoneRowState::NotFound);
        assert_eq!(only.notices, [DROPPED_BLOCKED]);
    }
    // 架電一覧の行と同じ文の注意
    let items = [("1".to_string(), vec!["11".to_string()])];
    let n = notices_of_companies(&c, &items, &no_call).await;
    assert_eq!(n[0].notices, ["同じ会社が契約中です"]);

    // サイトの番号も、ブロックの印があれば外す
    let p = page("https://example.co.jp/", "<p>TEL 03-0000-0006</p>");
    let r = site_result(&list[0], &Ok(vec![p]));
    let ((state, note, left), out) = drop_blocked(&c, &no_call, r).await.unwrap();
    assert_eq!((state, left.len(), out), (PhoneRowState::NotFound, 0, one));
    assert!(note.contains("ほかの番号は見つかりません"));

    // CSV を作る直前: 番号が入った会社と、無くなった会社を外す
    let ids = ["11", "15", "99"].map(str::to_string);
    let now = still_empty(&c, &ids).await.unwrap();
    assert_eq!(
        (now.empty, now.filled, now.missing),
        (vec!["11".into()], 1, 1)
    );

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
        companies: vec![id.into()],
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
        &|r| Box::pin(async move { Ok((r, Dropped::default())) }),
        &|t, r, _| got.lock().unwrap().push((t.company_id.clone(), r)),
    )
    .await
    .unwrap();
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

/// 同じ番号の取引が多すぎるときは、その番号だけを外し、ほかの番号は今までどおり確かめる
/// 担当者は架電一覧と同じ見方。読み切れなかった会社は対象に残さず、数にする
#[tokio::test]
async fn 担当者に番号がある取引は対象から外し_読めなければ数だけ出す() {
    let deal = |id: &str| rec(id, json!({ "dealname": format!("取引{id}") }));
    let company = |id: &str| rec(id, json!({ "name": format!("架空{id}") }));
    let hs = Arc::new(Hs {
        deals: (1..=9).map(|i| deal(&i.to_string())).collect(),
        companies: (11..=18).map(|i| company(&i.to_string())).collect(),
        contacts: vec![
            rec("31", json!({ "phone": "03-0000-0001" })),
            rec(
                "32",
                json!({ "phone": " ", "mobilephone": "090-0000-0001" }),
            ),
            rec("33", json!({ "lastname": "架空" })),
        ],
        links: vec![
            ("deals", "companies", "1", "11"),
            ("deals", "companies", "2", "12"),
            ("deals", "companies", "3", "13"),
            ("deals", "companies", "4", "14"),
            ("deals", "companies", "5", "15"),
            ("deals", "companies", "6", "16"),
            // 同じ会社に、読めない取引と、番号が無いと分かった取引がある
            ("deals", "companies", "7", "17"),
            ("deals", "companies", "8", "17"),
            // 同じ会社の片方の取引にだけ、番号のある担当者が付いている
            ("deals", "companies", "9", "13"),
            ("deals", "contacts", "1", "31"),
            ("deals", "contacts", "2", "32"),
            // 架電一覧が使うのは最初の人だけ
            ("deals", "contacts", "3", "33"),
            ("deals", "contacts", "3", "31"),
            ("deals", "contacts", "9", "31"),
            // 担当者の記録が返らない
            ("deals", "contacts", "5", "99"),
        ],
        broken: vec!["6", "7"],
        ..Default::default()
    });
    let c = client(hs).await;
    let deals = deals_without_phone(&c, 0).await.unwrap();
    let got = targets(&c, &deals, &[]).await.unwrap();
    let ids: Vec<&str> = got.list.iter().map(|t| t.deal_id.as_str()).collect();
    assert_eq!(ids, ["8", "4", "3"]);
    assert_eq!(got.unchecked, 2, "会社 15 と 16");
}

#[tokio::test]
async fn 取引が多すぎる番号だけを確かめきれないとして外す() {
    let mut deals = vec![rec(
        "1",
        json!({ "dennwa": "03-0000-0002", "bpo_4": "決裁者ブロック" }),
    )];
    deals.extend((10..5_011).map(|i| rec(&i.to_string(), json!({ "dennwa": "03-0000-0001" }))));
    let hs = Arc::new(Hs {
        deals,
        companies: vec![],
        contacts: vec![],
        links: vec![],
        ..Default::default()
    });
    let c = client(hs.clone()).await;
    let list: Vec<PhoneCandidate> = (1..4)
        .flat_map(|i| {
            let p = page(
                "https://example.co.jp/",
                &format!("<p>TEL 03-0000-000{i}</p>"),
            );
            site::candidates(&[p], "架空工業", None, "")
        })
        .collect();
    assert_eq!(list.len(), 3);
    let result = (PhoneRowState::Found, String::new(), list);
    let ((state, _, left), out) = drop_blocked(&c, &[], result).await.unwrap();
    assert_eq!(state, PhoneRowState::Found);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].phone, "03-0000-0003");
    assert_eq!(
        out,
        Dropped {
            blocked: 1,
            unsure: 1
        }
    );
    let mut notices = vec![];
    out.note(&mut notices);
    assert_eq!(notices, [DROPPED_BLOCKED, DROPPED_UNSURE]);
    // まとめて 1 回 + 1 つずつ 3 回。多すぎる番号の続きのページは読まない
    assert_eq!(hs.searches.lock().unwrap().len(), 4);
}

/// 1 日の数は監査 DB に残る (再起動しても 0 に戻らない)。日が変われば数え直す
#[tokio::test]
async fn 一日に読む数を残す() {
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    assert_eq!(take_quota(&audit, 7).await, Ok(7));
    assert_eq!(take_quota(&audit, 500).await, Ok(MAX_SITES));
    let set = |v: String| {
        let c = conn.lock().unwrap();
        c.execute("UPDATE flow_settings SET value = ?1", [v])
            .unwrap();
    };
    let day = now_text()[..10].to_string();
    set(format!("{day} {}", MAX_PER_DAY - 4));
    assert_eq!(take_quota(&audit, 30).await, Ok(4));
    assert_eq!(take_quota(&audit, 30).await, Ok(0));
    set(format!("2000/01/01 {MAX_PER_DAY}"));
    assert_eq!(take_quota(&audit, 2).await, Ok(2));
    set(format!("{day} x"));
    assert!(
        take_quota(&audit, 2).await.is_err(),
        "読めない数を 0 とみなさない"
    );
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
    assert_eq!(match_branch("架空工業", "架空工業株式会社"), Unknown);
    let c = |phone: &str, branch| PhoneCandidate {
        phone: phone.into(),
        source: PhoneSource::Deal,
        from: String::new(),
        url: String::new(),
        name: Yes,
        address: Unknown,
        branch,
        notes: Vec::new(),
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
