//! すべて合成データ。
use super::*;

fn props(at: &str, subject: &str, body: &str) -> Value {
    json!({"hs_timestamp": at, "hs_email_subject": subject, "hs_email_text": body,
        "hs_email_to_email": "a@client.test", "hs_email_status": "SENT"})
}
fn internal() -> Vec<String> {
    vec!["own.test".into()]
}
impl Store {
    pub(in super::super) fn for_test(
        today: NaiveDate,
        people: &[[&str; 4]],
        mails: &[[&str; 4]],
    ) -> Self {
        let mut store = Self {
            from: Some(today - Days::days(WINDOW_DAYS)),
            read_at: Some((midnight(today) + Days::hours(12)).with_timezone(&Utc)),
            ..Self::default()
        };
        for [id, created, name, stage] in people {
            let applicant = Applicant {
                created: time(created),
                name: (*name).into(),
                stage: (*stage).into(),
            };
            store.applicants.insert((*id).into(), applicant);
        }
        for (n, [deal, at, subject, body]) in mails.iter().enumerate() {
            if let Some(mut m) = mail(&props(at, subject, body), &internal()) {
                m.deals = vec![(*deal).into()];
                store.mails.insert(n.to_string(), m);
            }
        }
        store
    }
    pub(in super::super) fn log_for_test(&mut self, owner: &str) {
        let at = jst(Utc::now());
        self.senders.insert(owner.into(), at);
    }
}

#[test]
fn news_of_an_application_is_told_apart_from_other_mail() {
    use Kind::{About, Report};
    for (subject, body, want) in [
        ("【架空】応募者発生のご連絡", "", Some(Report)),
        ("【架空】応募者について", "", Some(Report)),
        ("選考スタートのお願い", "", Some(Report)),
        // 別の件名でも、本文に応募の知らせがある
        ("Re: 定例の件", "製造職に1名のご応募がございました。", Some(Report)),
        ("お打ち合わせの件", "新たに応募をいただいております。", Some(Report)),
        // 返信の件名だけでは、応募の知らせとみなさない
        ("Re: 【架空】応募者発生のご連絡", "面接は25日でお願いします。", Some(About)),
        (
            "Re: 【架空】応募者発生のご連絡",
            "応募者より、面接日程についてご連絡がございました。",
            Some(About),
        ),
        // 休業のお知らせへの返信でも、本文の連絡は見る
        (
            "Re: 年末年始の応募者対応について",
            "架空様の面接の件です。",
            Some(About),
        ),
        // 引用の中の知らせは数えない
        (
            "Re: ご確認",
            "面接の件、承知しました。\n2026年12月1日(火) 10:00 架空 <a@own.test>:\n> 応募が発生しました",
            Some(About),
        ),
        ("書類提出のご連絡", "履歴書をお送りします。", Some(About)),
        ("原稿の件", "応募が発生した際はご連絡します。", Some(About)),
        ("施策のご相談", "新たな応募獲得に向けた案です。", Some(About)),
        ("年末年始の応募者対応について", "応募が発生しました場合は1月に", None),
        ("面接のご案内", "ご応募ありがとうございます。", None),
        ("請求書の件", "ご確認ください。", None),
    ] {
        assert_eq!(kind(subject, own_text(body)), want, "{subject} / {body}");
    }
}

#[test]
fn only_mail_that_reached_a_client_is_kept() {
    let at = "2026-12-20T01:00:00Z";
    let ok = props(at, "応募者について", "");
    let m = mail(&ok, &internal()).unwrap();
    assert_eq!(m.at.to_rfc3339(), "2026-12-20T10:00:00+09:00");
    for (key, value) in [
        ("hs_email_status", "BOUNCED"),
        ("hs_email_status", "SCHEDULED"),
        ("hs_email_to_email", "b@own.test"),
        ("hs_email_to_email", ""),
    ] {
        let mut bad = ok.clone();
        bad[key] = json!(value);
        assert!(mail(&bad, &internal()).is_none(), "{key} {value}");
    }
}

#[test]
fn a_family_name_needs_an_honorific() {
    assert!(names("架空 一郎", "架空一郎を"));
    assert!(names("架空　一郎", "架空様の履歴書"));
    assert!(!names("架空 一郎", "架空の件"));
    assert!(!names("架 一郎", "架様"));
    assert!(!names("", "様"));
}

#[test]
fn mail_without_a_deal_follows_the_address_of_one_company_only() {
    let day = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
    let at = "2026-12-20T10:00:00+09:00";
    let news = "応募者発生のご連絡";
    let mut store = Store::for_test(day, &[], &[["1", at, "面接の件", ""], ["", at, news, ""]]);
    let index = store.index(|d| d == "1" || d == "9");
    assert_eq!(index.mails(&["1"], None, |d| d == "1").len(), 2);
    drop(index);
    // 同じ宛先と別の会社の取引でもやり取りしていれば、どちらのものか決めない
    let mut other = mail(&props(at, "面接の件", ""), &internal()).unwrap();
    other.deals = vec!["9".into()];
    store.mails.insert("other".into(), other);
    let index = store.index(|d| d == "1" || d == "9");
    assert_eq!(index.mails(&["1"], None, |d| d == "1").len(), 1);
}

/// 初回は今日から 1 日ずつさかのぼり、途中で失敗しても読めた日を引き継ぐ。以降は増えた分だけ読む。
#[tokio::test]
async fn reading_resumes_and_then_reads_only_new_mail() {
    use axum::{extract::Request, routing::any, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let searches = Arc::new(std::sync::Mutex::new(Vec::<(i64, i64)>::new()));
    let broken = Arc::new(AtomicUsize::new(3));
    let (seen, fail) = (searches.clone(), broken.clone());
    let app = Router::new().fallback(any(move |req: Request| {
        let (seen, fail) = (seen.clone(), fail.clone());
        async move {
            let path = req.uri().path().to_owned();
            let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let reply = if path.ends_with("/emails/search") {
                let f = &body["filterGroups"][0]["filters"];
                let ms = |i: usize| f[i]["value"].as_str().unwrap().parse::<i64>().unwrap();
                if seen.lock().unwrap().len() == fail.load(Ordering::SeqCst) {
                    return (StatusCode::BAD_REQUEST, Json(json!({})));
                }
                seen.lock().unwrap().push((ms(1), ms(2)));
                let mut p = props("2026-12-20T01:00:00Z", "応募者発生のご連絡", "");
                p["hubspot_owner_id"] = json!("77");
                json!({"results": [{"id": "1", "properties": p}]})
            } else if path.ends_with("/pipelines/0-421") {
                json!({"results": [{"stages": [{"id": "s1", "label": "応募受付"}]}]})
            } else if path.contains("/associations/") {
                json!({"results": [{"from": {"id": "1"}, "to": [{"toObjectId": 5}]}]})
            } else {
                json!({"results": [{"id": "9", "properties": {"hs_pipeline_stage": "s1", "ouboshashimei": "架空 一郎"}}]})
            };
            (StatusCode::OK, Json(reply))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let options = crate::hubspot::ClientOptions {
        search_min_interval: Duration::ZERO,
        ..Default::default()
    };
    let hs = HubSpotClient::new("test".into(), &base, options).unwrap();
    let cache = Cache::default();
    let now = time("2026-12-22T12:00:00+09:00")
        .unwrap()
        .with_timezone(&Utc);
    let ids = ["9".to_owned()];
    let read = |now| cache.refresh(&hs, &ids, &[], now);
    assert!(read(now).await.is_err());
    assert_eq!(
        cache.lock().store.from,
        NaiveDate::from_ymd_opt(2026, 12, 20)
    );
    assert!(!cache.lock().store.ready());
    broken.store(usize::MAX, Ordering::SeqCst);
    read(now).await.unwrap();
    {
        let inner = cache.lock();
        assert!(inner.store.ready() && inner.store.logs("77") && !inner.store.logs("78"));
        assert_eq!(inner.store.mails["1"].deals, ["5"]);
        assert_eq!(inner.store.applicants["9"].stage, "応募受付");
        // 今日 + さかのぼり 30 日 + やり直したときの増えた分
        assert_eq!(searches.lock().unwrap().len(), 32);
    }
    let later = now + Days::minutes(5);
    read(later).await.unwrap();
    let seen = searches.lock().unwrap();
    assert_eq!(seen.len(), 33);
    let start = (now - Days::minutes(OVERLAP_MINUTES)).timestamp_millis();
    assert_eq!(seen[32], (start, later.timestamp_millis()));
}
