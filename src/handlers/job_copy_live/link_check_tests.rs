//! 値はすべて作り物。
use super::*;

const NIGHT: &str = "2027-01-05T00:12:30+09:00";

fn header() -> Vec<String> {
    COLUMNS.iter().map(|c| c.to_string()).collect()
}
fn state_row(item: &str, value: &str) -> Vec<String> {
    vec!["状態".into(), item.into(), value.into()]
}
/// (まとまり, 理由, 種類, 担当, 担当ID, 日付, 候補の取引, 件数)。日付が空なら「件数」の行。
fn data_row(c: [&str; 8]) -> Vec<String> {
    let section = if c[5].is_empty() { "件数" } else { "一覧" };
    [section, "", ""]
        .into_iter()
        .chain(c)
        .map(str::to_string)
        .collect()
}
fn sheet(changes: &[(&str, &str)]) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = [
        ("形の版", "1"),
        ("書いた時刻", "2027-01-05T05:10:21+09:00"),
        ("夜の処理の開始", NIGHT),
        ("夜の処理の終了", "2027-01-05T00:54:24+09:00"),
        ("結果", "成功"),
        ("最後に成功した時刻", "2027-01-05T00:54:24+09:00"),
        ("数の時点", "2027-01-05T00:54:20+09:00"),
        ("対象の初日", "2026-12-01"),
        ("対象の終わり", "2027-01-04"),
        ("直せる漏れ", "3"),
        ("理由つきの残り", "1204"),
        ("外した数", "9"),
        ("外した数のうち契約の期間内", "5"),
        ("件数の行数", "4"),
        ("一覧の行数", "2"),
    ]
    .into_iter()
    .map(|(k, v)| {
        let v = changes.iter().find(|(c, _)| *c == k).map_or(v, |c| c.1);
        state_row(k, v)
    })
    .collect();
    rows.extend(
        [
            [
                FIXABLE,
                "契約の期間内",
                "メール",
                "見本太郎",
                "11",
                "",
                "",
                "2",
            ],
            [
                FIXABLE,
                "候補の契約が複数",
                "MTG",
                "見本花子",
                "12",
                "",
                "",
                "1",
            ],
            [
                REMAINING,
                "会社までしか分からない",
                "電話",
                "見本太郎",
                "11",
                "",
                "",
                "1200",
            ],
            [
                REMAINING,
                "見たことのない理由",
                "電話",
                "担当不明",
                "",
                "",
                "",
                "4",
            ],
            [
                FIXABLE,
                "候補の契約が複数",
                "MTG",
                "見本花子",
                "12",
                "2027-01-03",
                "902: 見本工業_第1 / 903: 見本工業_第2 / ほか2件",
                "1",
            ],
            [
                FIXABLE,
                "契約の期間内",
                "メール",
                "見本太郎",
                "11",
                "2027-01-04",
                "901: 見本商事_本社",
                "2",
            ],
        ]
        .map(data_row),
    );
    rows
}
fn loaded(rows: &[Vec<String>]) -> Loaded {
    match parse(&header(), rows) {
        Ok(check) => Loaded::Read(check),
        Err(_) => Loaded::Malformed,
    }
}
fn at(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}
fn seen(loaded: &Loaded, now: &str) -> (LinkCheckState, String) {
    let a = answer(loaded, at(now), LinkCheckOwner::Ready, None);
    (a.state, a.line)
}
const NOON: &str = "2027-01-05T12:00:00+09:00";
const NUMBERS: &str = "直せる漏れ 3 件・理由つきの残り 1,204 件";

#[test]
fn 八つの状態を見分けて言葉を出す() {
    use LinkCheckState::*;
    let unreadable = "昨夜の紐付けを読めませんでした".to_string();
    assert_eq!(
        seen(&Loaded::NotPrepared, NOON),
        (NotPrepared, "昨夜の紐付けは、まだ用意されていません".into())
    );
    assert_eq!(
        seen(&Loaded::Unreadable, NOON),
        (Unreadable, unreadable.clone())
    );
    assert_eq!(
        seen(&loaded(&sheet(&[("形の版", "2")])), NOON),
        (Malformed, unreadable)
    );
    assert_eq!(
        seen(&loaded(&sheet(&[])), "2027-01-06T12:00:00+09:00"),
        (
            NoRecord,
            format!(
                "昨夜の記録がまだありません（最後の記録 1/5 0:54）・数は 1/5 の時点・{NUMBERS}"
            )
        )
    );
    for (result, state, words) in [
        ("失敗", Failed, "昨夜の更新は失敗しました"),
        ("見送り", Skipped, "昨夜の紐付けは見送りました"),
    ] {
        let failed = [
            ("結果", result),
            ("最後に成功した時刻", "2027-01-04T00:54:24+09:00"),
            ("数の時点", "2027-01-04T00:54:20+09:00"),
        ];
        assert_eq!(
            seen(&loaded(&sheet(&failed)), NOON),
            (
                state,
                format!("{words}（最後の成功 1/4 0:54）・数は 1/4 の時点・{NUMBERS}")
            )
        );
    }
    let old = [("数の時点", "2027-01-04T00:54:20+09:00")];
    assert_eq!(
        seen(&loaded(&sheet(&old)), NOON),
        (
            OldCounts,
            format!("昨夜の紐付け 1/5 0:54 成功・数は 1/4 の時点・{NUMBERS}")
        )
    );
    assert_eq!(
        seen(&loaded(&sheet(&[])), NOON),
        (Ok, format!("昨夜の紐付け 1/5 0:54 成功・{NUMBERS}"))
    );
}

#[test]
fn 記録の無い夜は失敗と見送りより先に出す() {
    for result in ["失敗", "見送り"] {
        let s = loaded(&sheet(&[("結果", result)]));
        assert_eq!(
            seen(&s, "2027-01-06T12:00:00+09:00").0,
            LinkCheckState::NoRecord
        );
    }
}

#[test]
fn 朝六時までは前の夜の分を出す() {
    let s = loaded(&sheet(&[]));
    for (now, want) in [
        ("2027-01-05T23:59:59+09:00", LinkCheckState::Ok),
        ("2027-01-06T00:00:00+09:00", LinkCheckState::Ok),
        ("2027-01-06T05:59:59+09:00", LinkCheckState::Ok),
        ("2027-01-06T06:00:00+09:00", LinkCheckState::NoRecord),
        // 日付は日本時間で見る (UTC では 1/5 のまま)。
        ("2027-01-05T21:00:00Z", LinkCheckState::NoRecord),
        ("2027-01-05T20:59:59Z", LinkCheckState::Ok),
    ] {
        assert_eq!(seen(&s, now).0, want, "{now}");
    }
}

#[test]
fn 朝六時より前でも_おととい以前の記録は昨夜の分にしない() {
    let s = loaded(&sheet(&[])); // 開始は 1/5
    for (now, want) in [
        ("2027-01-06T03:00:00+09:00", LinkCheckState::Ok), // 昨日
        ("2027-01-07T00:00:00+09:00", LinkCheckState::NoRecord), // おととい
        ("2027-01-07T05:59:59+09:00", LinkCheckState::NoRecord),
        ("2027-01-12T03:00:00+09:00", LinkCheckState::NoRecord), // 一週間前
    ] {
        assert_eq!(seen(&s, now).0, want, "{now}");
    }
}

#[test]
fn 月と年の変わり目でも昨日を見分ける() {
    for (started, yesterday, two_days) in [
        ("2026-12-31", "2027-01-01", "2027-01-02"),
        ("2027-01-31", "2027-02-01", "2027-02-02"),
        ("2027-02-28", "2027-03-01", "2027-03-02"),
        ("2028-02-29", "2028-03-01", "2028-03-02"),
    ] {
        let start = format!("{started}T00:12:30+09:00");
        let counted = format!("{started}T00:54:20+09:00");
        let s = loaded(&sheet(&[
            ("夜の処理の開始", start.as_str()),
            ("数の時点", counted.as_str()),
        ]));
        for (day, clock, want) in [
            (started, "06:00:00", LinkCheckState::Ok),
            (yesterday, "05:59:59", LinkCheckState::Ok),
            (yesterday, "06:00:00", LinkCheckState::NoRecord),
            (two_days, "05:59:59", LinkCheckState::NoRecord),
        ] {
            let now = format!("{day}T{clock}+09:00");
            assert_eq!(seen(&s, &now).0, want, "{started} {now}");
        }
    }
}

#[test]
fn 時刻は日本時間に直して日をまたいでも合う() {
    // UTC で書かれた 1/4 15:12 は日本時間の 1/5 0:12。
    let s = loaded(&sheet(&[
        ("夜の処理の開始", "2027-01-04T15:12:30Z"),
        ("夜の処理の終了", "2027-01-04T15:54:24Z"),
    ]));
    let (state, line) = seen(&s, NOON);
    assert_eq!(state, LinkCheckState::Ok);
    assert!(line.starts_with("昨夜の紐付け 1/5 0:54 成功"), "{line}");
}

#[test]
fn 一度も数えていなければ数も一覧も出さない() {
    let mut rows = sheet(&[
        ("数の時点", ""),
        ("直せる漏れ", ""),
        ("理由つきの残り", ""),
        ("件数の行数", "0"),
        ("一覧の行数", "0"),
    ]);
    rows.retain(|r| r[0] == "状態");
    let a = answer(&loaded(&rows), at(NOON), LinkCheckOwner::Ready, None);
    assert_eq!(a.state, LinkCheckState::OldCounts);
    assert_eq!(a.line, "昨夜の紐付け 1/5 0:54 成功");
    assert!(a.detail.is_none());
}

#[test]
fn 書きかけや形の違う表は使わない() {
    for change in [
        ("件数の行数", "5"),
        ("一覧の行数", "1"),
        ("一覧の行数", ""),
        ("直せる漏れ", "4"),
        ("理由つきの残り", "1203"),
        ("直せる漏れ", ""),
        ("形の版", ""),
        ("結果", "不明"),
        ("夜の処理の開始", ""),
        ("数の時点", "昨日"),
        // 数えていないのに件数の行がある。
        ("数の時点", ""),
    ] {
        assert!(parse(&header(), &sheet(&[change])).is_err(), "{change:?}");
    }
    let mut short = header();
    short.retain(|c| c != "担当ID");
    assert!(parse(&short, &sheet(&[])).is_err());
    assert!(parse(&[], &[]).is_err());
    let mut zero = sheet(&[]);
    *zero.last_mut().unwrap().last_mut().unwrap() = "0".into();
    assert!(parse(&header(), &zero).is_err());
}

#[test]
fn 列の並びが違っても名前で引く() {
    let mut h = header();
    h.reverse();
    let rows: Vec<Vec<String>> = sheet(&[])
        .into_iter()
        .map(|mut r| {
            r.resize(COLUMNS.len(), String::new());
            r.reverse();
            r
        })
        .collect();
    assert!(parse(&h, &rows).is_ok());
}

#[test]
fn 中身は全員なら全部_担当を選べばその人の分() {
    let s = loaded(&sheet(&[]));
    let all = answer(&s, at(NOON), LinkCheckOwner::Ready, None)
        .detail
        .unwrap();
    assert!(all.everyone);
    assert_eq!((all.fixable, all.remaining), (3, 1204));
    assert_eq!(all.excluded_in_contract, Some(5));
    // 知らない理由もそのままの言葉で出す。直せる漏れが先、件数の多い順。
    assert_eq!(
        all.reasons
            .iter()
            .map(|r| (r.group.as_str(), r.reason.as_str(), r.count))
            .collect::<Vec<_>>(),
        [
            (FIXABLE, "契約の期間内", 2),
            (FIXABLE, "候補の契約が複数", 1),
            (REMAINING, "会社までしか分からない", 1200),
            (REMAINING, "見たことのない理由", 4),
        ]
    );
    assert_eq!(
        all.owners
            .iter()
            .map(|o| (o.owner.as_str(), o.fixable, o.remaining))
            .collect::<Vec<_>>(),
        [
            ("見本太郎", 2, 1200),
            ("見本花子", 1, 0),
            ("担当不明", 0, 4)
        ]
    );
    assert_eq!(all.rows[0].date, "2027-01-04"); // 新しい順
    assert_eq!(all.rows[1].deals.len(), 2);
    assert_eq!(all.rows[1].other_deals, 2);

    let a = answer(&s, at(NOON), LinkCheckOwner::Ready, Some("12"));
    assert!(a.line.ends_with(NUMBERS)); // 1 行は全員の数のまま
    let one = a.detail.unwrap();
    assert!(!one.everyone);
    assert_eq!((one.fixable, one.remaining), (1, 0));
    assert_eq!(one.rows.len(), 1);
    assert_eq!(one.rows[0].owner, "見本花子");
}

#[test]
fn 本人が分かるまでは他の人の分を出さない() {
    let s = loaded(&sheet(&[]));
    let a = answer(&s, at(NOON), LinkCheckOwner::Preparing, None);
    assert_eq!(a.state, LinkCheckState::Ok);
    let d = a.detail.unwrap();
    assert!(d.rows.is_empty() && d.reasons.is_empty() && d.owners.is_empty());
}

#[test]
fn 読み先は専用の設定が先で_空は無いのと同じ() {
    let id = |link: &'static str, consulting: &'static str| {
        spreadsheet_id(move |k| {
            Some(match k {
                "CONSULTING_LINK_CHECK_SPREADSHEET_ID" => link.to_string(),
                "CONSULTING_SPREADSHEET_ID" => consulting.to_string(),
                other => panic!("読まない設定: {other}"),
            })
        })
    };
    assert_eq!(id("link", "consulting").as_deref(), Some("link"));
    assert_eq!(id(" ", "consulting").as_deref(), Some("consulting"));
    assert_eq!(id("", ""), None);
    assert_eq!(spreadsheet_id(|_| None), None);
}

#[test]
fn タブが無い返事だけを用意されていないとみなす() {
    assert!(tab_is_missing(
        "Sheets API 失敗 (x): status=400 Bad Request body={\"error\":{\"message\":\"Unable to parse range: 'x'\"}}"
    ));
    assert!(!tab_is_missing("Sheets API 失敗 (x): status=403 Forbidden"));
    assert!(!tab_is_missing("Sheets API 失敗 (x): status=404 Not Found"));
}

#[tokio::test]
async fn 認可は未連携のmtgと同じ() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    use tower_sessions::{MemoryStore, SessionManagerLayer};
    // 本物のシートを読みに行かないよう、作り物の値を先に入れておく。
    *CACHE.lock().await = Some((Instant::now(), Arc::new(loaded(&sheet(&[])))));
    for (login, query, status, code) in [
        (None, "owner=all", 401, "login_required"),
        (
            Some(("one@example.invalid", LOGIN_METHOD_GOOGLE_OIDC)),
            "owner=all",
            403,
            "job_copy_access_denied",
        ),
        (
            Some(("one@example.test", "password")),
            "owner=all",
            403,
            "job_copy_access_denied",
        ),
        (
            Some(("one@example.test", LOGIN_METHOD_GOOGLE_OIDC)),
            "owner=x",
            400,
            "invalid_record_id",
        ),
        (
            Some(("one@example.test", LOGIN_METHOD_GOOGLE_OIDC)),
            "owner=12",
            200,
            "",
        ),
    ] {
        let mut state = crate::handlers::admin::contract_tests::test_state(None);
        Arc::get_mut(&mut state).unwrap().config.allowed_domains = vec!["example.test".into()];
        let app = super::super::router()
            .layer(axum::middleware::from_fn(
                move |session: Session,
                      req: axum::extract::Request,
                      next: axum::middleware::Next| async move {
                    if let Some((email, method)) = login {
                        session.insert(SESSION_USER_KEY, email).await.unwrap();
                        session
                            .insert(SESSION_LOGIN_METHOD_KEY, method)
                            .await
                            .unwrap();
                    }
                    next.run(req).await
                },
            ))
            .layer(SessionManagerLayer::new(MemoryStore::default()))
            .with_state(state);
        let mut bodies = Vec::new();
        for path in ["unlinked-mtg", "link-check"] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/job-copy/{path}?{query}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let got = res.status().as_u16();
            let cache = res.headers().get(header::CACHE_CONTROL).cloned();
            let bytes = axum::body::to_bytes(res.into_body(), 100_000)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            bodies.push((got, cache, body));
        }
        let (got, cache, body) = bodies.pop().unwrap();
        assert_eq!(got, status, "{query} {login:?} {body}");
        if status == 200 {
            assert_eq!(cache.unwrap(), "private, no-store");
            assert_eq!(body["detail"]["rows"][0]["owner"], "見本花子");
            assert_eq!(body["detail"]["rows"].as_array().unwrap().len(), 1);
        } else {
            assert_eq!(body["code"], code);
            assert!(body.get("line").is_none());
            // 断り方は、未連携のMTG の一覧と同じ。
            assert_eq!((bodies[0].0, &bodies[0].2["code"]), (status, &json!(code)));
        }
    }
}
