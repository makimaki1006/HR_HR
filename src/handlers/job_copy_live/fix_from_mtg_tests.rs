use super::core::*;
use std::collections::BTreeMap;

const VTT: &str = "WEBVTT\n\n1\n00:00:01.000 --> 00:00:03.000\n担当 一郎: 本日はよろしくお願いします。\n\n2\n00:01:05.500 --> 00:01:09.000\n先方 花子: 求人の月給は25万円に上げることにしました。年間休日も120日にします。\n\n3\n00:02:00.000 --> 00:02:04.000\n先方 花子: 賞与はまだ社内で検討中です。\n\n4\n00:03:00.000 --> 00:03:04.000\n担当 一郎: 未経験歓迎を足してはどうでしょうか。\n";

fn setup() -> (
    Vec<Cue>,
    BTreeMap<String, Side>,
    Vec<String>,
    Vec<ListingText>,
) {
    let cues = parse_vtt(VTT);
    let sides = sides(&cues, "担当 一郎", &[], &["example.test"]);
    let masked = cues.iter().map(|c| mask(&c.text, &[])).collect();
    let listing = ListingText {
        key: "L1".into(),
        id: "1".into(),
        media: "hrh".into(),
        title: "事務スタッフ".into(),
        publication: "掲載中".into(),
        fields: vec![
            ("給与補足".into(), "月給23万円".into()),
            ("応募資格".into(), "経験者".into()),
        ],
        changed_after: None,
    };
    (cues, sides, masked, vec![listing])
}

fn raw(status: &str, field: &str, from: &str, to: &str, n: usize, quote: &str) -> Raw {
    Raw {
        status: status.into(),
        listing: "L1".into(),
        field: field.into(),
        from: from.into(),
        to: to.into(),
        quotes: vec![(n, quote.into())],
        why: String::new(),
    }
}

#[test]
fn vtt_keeps_time_and_speaker() {
    let (cues, sides, ..) = setup();
    // 同じ話し手の続く字幕は 1 発言にまとめる
    assert_eq!(cues.len(), 3);
    assert_eq!(cues[1].speaker, "先方 花子");
    assert!(cues[1].text.ends_with("検討中です。"));
    assert_eq!(clock(cues[1].start_ms), "01:05");
    assert_eq!(sides["担当 一郎"], Side::Ours);
    assert_eq!(sides["先方 花子"], Side::Customer);
}

#[test]
fn a_decision_by_the_customer_with_matching_numbers_is_ready() {
    let (cues, sides, masked, listings) = setup();
    let out = check(
        &[raw(
            "decided",
            "給与補足",
            "月給23万円",
            "月給25万円",
            2,
            "月給は25万円に上げることにしました",
        )],
        &cues,
        &masked,
        &sides,
        &listings,
        None,
    );
    assert_eq!(out.proposals.len(), 1);
    let p = &out.proposals[0];
    // 給与に触る案なので、ほかに理由が無くても注意を付けて「確かめてください」
    assert!(
        p.reasons.is_empty() && p.targets[0].reasons.is_empty(),
        "{:?}",
        p.reasons
    );
    assert_eq!(
        p.cautions,
        ["給与に触る案です。全文を見比べてから使ってください"]
    );
    assert_eq!(p.state, FixState::Check);
    assert_eq!(p.targets[0].after.as_deref(), Some("月給25万円"));
    assert_eq!(p.quotes[0].at, "01:05");
}

#[test]
fn checks_drop_or_hold_what_the_transcript_does_not_support() {
    let (cues, sides, masked, listings) = setup();
    let out = check(
        &[
            // 引用が文字起こしに無い → 捨てる
            raw(
                "decided",
                "給与補足",
                "月給23万円",
                "月給26万円",
                2,
                "月給は26万円にしました",
            ),
            // 求人に無い項目 → 捨てる
            raw(
                "decided",
                "賞与",
                "",
                "賞与年2回",
                2,
                "月給は25万円に上げることにしました",
            ),
            // 数字が発言に無い → 確かめて
            raw(
                "decided",
                "給与補足",
                "月給23万円",
                "月給28万円",
                2,
                "月給は25万円に上げることにしました",
            ),
            // 弊社の提案 → 確かめて
            raw(
                "proposed",
                "応募資格",
                "経験者",
                "未経験歓迎",
                3,
                "未経験歓迎を足してはどうでしょうか",
            ),
            // 検討中 → 修正案にしない
            raw(
                "considering",
                "給与補足",
                "",
                "",
                2,
                "賞与はまだ社内で検討中です",
            ),
        ],
        &cues,
        &masked,
        &sides,
        &listings,
        None,
    );
    let reasons: Vec<&str> = out.dropped.iter().map(|d| d.reason.as_str()).collect();
    assert_eq!(
        reasons,
        ["引用が文字起こしに無い", "求人に無い項目への直し"]
    );
    assert_eq!(out.considering.len(), 1);
    assert_eq!(out.proposals.len(), 2);
    assert!(out.proposals.iter().all(|p| p.state == FixState::Check));
    // 数字は求人ごとの元の文と比べる
    assert!(out.proposals.iter().flat_map(|p| &p.targets).any(|t| t
        .reasons
        .iter()
        .any(|r| r.contains("28") && r.contains("ありません"))));
    assert!(out
        .proposals
        .iter()
        .any(|p| p.decision == Decision::Proposed));
}

#[test]
fn phone_mail_and_applicant_names_are_masked() {
    let t = mask(
        "架空太郎さんから 090-1234-5678 と taro@example.test に連絡。架空さんは来週面接。月給25万円",
        &["架空 太郎".into()],
    );
    assert!(
        !t.contains("090") && !t.contains("@") && !t.contains("架空"),
        "{t}"
    );
    assert!(t.contains("月給25万円"));
}

#[test]
fn numbers_read_units_and_kanji() {
    let n = numbers("月給25万円、年間休日百二十日、9:00〜18:00、時給1,200円");
    for v in [250_000, 120, 9, 18, 1200] {
        assert!(n.contains(&v), "{v} {n:?}");
    }
}

/// 本物の MTG で試す（明示実行だけ）。書き込みはしない。結果は FIX_TRIAL_OUT のフォルダに書く。
/// FIX_TRIAL_MTGS は「取引の番号 録画UUID」を 1 行に 1 つ。FIX_TRIAL_CALLS は MiniMax を呼んでよい回数。
#[tokio::test]
#[ignore]
async fn real_meeting_trial() {
    use super::*;
    // HubSpot・Zoom の読み取りで止まったときの理由を見る
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter("warn")
        .try_init();
    let token = std::env::var("HUBSPOT_ACCESS_TOKEN").expect("token");
    let service = JobReadService::new(token).unwrap();
    let out_dir = std::env::var("FIX_TRIAL_OUT").expect("FIX_TRIAL_OUT");
    let limit: usize = std::env::var("FIX_TRIAL_CALLS")
        .expect("calls")
        .parse()
        .unwrap();
    CALL_LIMIT.store(limit, std::sync::atomic::Ordering::SeqCst);
    let list = std::fs::read_to_string(std::env::var("FIX_TRIAL_MTGS").expect("mtgs")).unwrap();
    for line in list.lines().filter(|l| !l.trim().is_empty()) {
        let (deal, uuid) = line.trim().split_once(' ').expect("deal uuid");
        let meeting = deal_meetings(deal)
            .await
            .ok()
            .and_then(|m| m.into_iter().find(|m| m.uuid == uuid.trim()));
        let Some(meeting) = meeting else {
            eprintln!("{deal}: MTG が見つからない");
            continue;
        };
        let file = format!("{out_dir}/{deal}_{}.json", meeting.date);
        if std::path::Path::new(&file).exists() {
            continue;
        }
        let deadline = Instant::now() + RUN_TIMEOUT;
        match make(&service, deal, meeting, deadline).await {
            Ok(r) => {
                std::fs::write(&file, serde_json::to_string_pretty(&r).unwrap()).unwrap();
                if let Some(t) = TRACE.lock().unwrap().take() {
                    std::fs::write(format!("{file}.trace"), t.to_string()).unwrap();
                }
                // 見比べるための文字起こし（伏せる前）も同じ場所に置く
                if let Ok(rec) = read_recording(uuid.trim()).await {
                    std::fs::write(format!("{file}.vtt"), rec.vtt).unwrap();
                }
                eprintln!("{deal}: 案 {} 件", r.proposals.len());
            }
            Err(e) => eprintln!("{deal}: 失敗 {}", e.1),
        }
    }
    eprintln!(
        "MiniMax の呼び出し {} 回",
        CALLS.load(std::sync::atomic::Ordering::SeqCst)
    );
}

#[test]
fn handoff_applies_changes_and_refuses_a_changed_listing() {
    use super::*;
    let body = "仕事内容：事務\n給与補足：月給23万円\n";
    let record = Record {
        id: "7".into(),
        properties: [
            ("id_hrhakkaa".to_string(), Some("1".to_string())),
            ("hrh_kyuujinhyou_honbun".to_string(), Some(body.to_string())),
        ]
        .into_iter()
        .collect(),
    };
    let meeting = FixMeeting {
        uuid: "u".into(),
        date: "2026-12-01".into(),
        at: String::new(),
        subject: "定例".into(),
        host: String::new(),
        minutes: String::new(),
        mtg_type: String::new(),
        link_certainty: "高".into(),
    };
    let change = |before: &str| HandoffChange {
        field: "給与補足".into(),
        before: before.into(),
        replace_from: "月給23万円".into(),
        replace_to: "月給25万円".into(),
    };
    let out = handoff_file(
        &record,
        &meeting,
        &[change("月給23万円")],
        "tester@example.test",
    )
    .unwrap();
    assert_eq!(out["row"]["給与補足"], "月給25万円");
    assert_eq!(out["row"]["仕事内容"], "事務");
    assert_eq!(out["base_body_hash"], crate::job_gen::drafts::hash(body));
    let err = handoff_file(&record, &meeting, &[change("月給22万円")], "t").unwrap_err();
    assert_eq!(err.1, "listing_changed");
}

#[test]
fn an_empty_refusing_or_odd_answer_is_not_read_as_no_fix() {
    assert!(parse_answer("なし").understood);
    assert!(parse_answer("なし。直す話はありませんでした。").understood);
    for bad in [
        "",
        "   ",
        "申し訳ありませんが、お手伝いできません。",
        "{\"status\":\"decided\", \"listing\":",
    ] {
        let a = parse_answer(bad);
        assert!(!a.understood, "{bad:?} {a:?}");
    }
    // 配列や ```json の囲みで返っても読む
    let line = r#"{"status":"decided","listing":"L1","field":"給与補足","from":"a","to":"b","quotes":[{"n":2,"text":"月給は25万円に上げることにしました"}],"why":""}"#;
    for text in [format!("[{line}]"), format!("```json\n{line}\n```")] {
        let a = parse_answer(&text);
        assert!(a.understood && a.raws.len() == 1, "{text} {a:?}");
    }
    // 読めない行は数える
    let a = parse_answer(&format!("{line}\n{{\"status\":"));
    assert_eq!((a.raws.len(), a.broken, a.understood), (1, 1, true));
}

#[test]
fn apply_keeps_other_newlines_deletes_lines_and_appends_after() {
    // 改行だけ違う文に当てても、ほかの行の改行は消えない
    let before = "【仕事】\n倉庫の\n仕分け作業\n【時間】\n9時から";
    assert_eq!(
        apply(before, "倉庫の 仕分け作業", "倉庫の検品作業").as_deref(),
        Some("【仕事】\n倉庫の検品作業\n【時間】\n9時から")
    );
    // 消すだけ（行ごと）
    assert_eq!(
        apply("月給25万円\n※4月入社の方\n賞与あり", "※4月入社の方", "").as_deref(),
        Some("月給25万円\n賞与あり")
    );
    assert_eq!(
        apply("月給25万円\n※4月入社の方", "※4月入社の方", "").as_deref(),
        Some("月給25万円")
    );
    // 足すのは後ろ（重ねても順は変わらない）
    let once = apply("月給23万円\n賞与あり", "月給23万円", "月給25万円").unwrap();
    assert_eq!(
        apply(&once, "", "昇給年1回").as_deref(),
        Some("月給25万円\n賞与あり\n昇給年1回")
    );
    assert_eq!(apply("月給23万円", "", ""), None);
    assert_eq!(apply("月給23万円", "月給30万円", "月給35万円"), None);
}

fn listing(key: &str, id: &str, title: &str, place: &str) -> ListingText {
    ListingText {
        key: key.into(),
        id: id.into(),
        media: "airwork".into(),
        title: title.into(),
        publication: "掲載中".into(),
        fields: vec![
            ("求める人材".into(), "経験者".into()),
            ("勤務地".into(), place.into()),
        ],
        changed_after: None,
    }
}

fn vtt(lines: &[(&str, &str)]) -> String {
    let mut s = String::from("WEBVTT\n\n");
    for (i, (who, text)) in lines.iter().enumerate() {
        s.push_str(&format!(
            "{}\n00:{:02}:00.000 --> 00:{:02}:05.000\n{who}: {text}\n\n",
            i + 1,
            i,
            i
        ));
    }
    s
}

fn run_check(
    lines: &[(&str, &str)],
    host: &str,
    listings: &[ListingText],
    raws: &[Raw],
) -> FixChecked {
    let cues = parse_vtt(&vtt(lines));
    let sides = sides(&cues, host, &[], &["example.test"]);
    let masked: Vec<String> = cues.iter().map(|c| mask(&c.text, &[])).collect();
    check(raws, &cues, &masked, &sides, listings, None)
}

#[test]
fn unknown_speakers_refusals_and_no_thanks_are_not_ready() {
    let l = vec![listing("L1", "1", "倉庫スタッフ", "架空県架空市")];
    let to_raw = |n: usize, q: &str| Raw {
        status: "decided".into(),
        listing: "L1".into(),
        field: "求める人材".into(),
        from: "経験者".into(),
        to: "未経験歓迎".into(),
        quotes: vec![(n, q.into())],
        why: String::new(),
    };
    // 話し手が分からない（ホストが分からない）
    let out = run_check(
        &[
            ("甲", "求人の応募資格を未経験歓迎に変えましょう"),
            ("乙", "はい、それでお願いします"),
        ],
        "",
        &l,
        &[to_raw(2, "はい、それでお願いします")],
    );
    let p = &out.proposals[0];
    assert_eq!(p.state, FixState::Check);
    assert!(
        p.reasons.iter().any(|r| r.contains("分かりません")),
        "{:?}",
        p.reasons
    );
    // お客様が断った発言を根拠にした
    let out = run_check(
        &[
            ("甲", "求人の応募資格を未経験歓迎に変えましょうか"),
            ("乙", "いや、応募資格は変えないでください"),
        ],
        "甲",
        &l,
        &[to_raw(2, "応募資格は変えないでください")],
    );
    assert_eq!(out.proposals[0].state, FixState::Check);
    assert!(out.proposals[0]
        .reasons
        .iter()
        .any(|r| r.contains("変えないで")));
    // 弊社の提案に「いえ、今のままで大丈夫です」
    let out = run_check(
        &[
            ("甲", "求人の応募資格を未経験歓迎に変えてはどうでしょうか"),
            ("乙", "いえ、今のままで大丈夫です"),
        ],
        "甲",
        &l,
        &[to_raw(1, "応募資格を未経験歓迎に変えてはどうでしょうか")],
    );
    assert_eq!(
        out.proposals[0].state,
        FixState::Check,
        "{:?}",
        out.proposals[0].reasons
    );
    assert!(out.proposals[0]
        .reasons
        .iter()
        .any(|r| r.contains("断る言葉")));
    // 弊社の提案に「はい、それでお願いします」は、お客様が決めたことにする
    let out = run_check(
        &[
            ("甲", "求人の応募資格を未経験歓迎に変えてはどうでしょうか"),
            ("乙", "はい、それでお願いします"),
        ],
        "甲",
        &l,
        &[to_raw(1, "応募資格を未経験歓迎に変えてはどうでしょうか")],
    );
    assert_eq!(
        out.proposals[0].state,
        FixState::Ready,
        "{:?}",
        out.proposals[0].reasons
    );
}

#[test]
fn a_fix_for_another_place_is_not_ready() {
    let l = vec![
        listing("L1", "1", "整備スタッフ", "架空県北野市"),
        listing("L2", "2", "整備スタッフ", "架空県南野市"),
    ];
    let raw = |key: &str| Raw {
        status: "decided".into(),
        listing: key.into(),
        field: "求める人材".into(),
        from: "経験者".into(),
        to: "未経験歓迎".into(),
        quotes: vec![(2, "北野は未経験者に広げる求人にします".into())],
        why: String::new(),
    };
    let lines = [
        ("甲", "北野の求人のお話です"),
        ("乙", "北野は未経験者に広げる求人にします"),
    ];
    let out = run_check(&lines, "甲", &l, &[raw("L1"), raw("L2")]);
    // 同じ直しは 1 件にまとめ、求人ごとに確かめる
    assert_eq!(out.proposals.len(), 1);
    let by: BTreeMap<&str, &FixTarget> = out.proposals[0]
        .targets
        .iter()
        .map(|t| (t.listing_id.as_str(), t))
        .collect();
    assert_eq!(by["1"].state, FixState::Ready, "{:?}", by["1"].reasons);
    assert_eq!(by["2"].state, FixState::Check);
    assert!(by["2"].reasons.iter().any(|r| r.contains("北野")));
    // どちらの勤務地か分からない
    let out = run_check(
        &[
            ("甲", "求人の応募資格の話です"),
            ("乙", "未経験者に広げる求人にします"),
        ],
        "甲",
        &l,
        &[Raw {
            quotes: vec![(2, "未経験者に広げる求人にします".into())],
            ..raw("L1")
        }],
    );
    assert_eq!(out.proposals[0].state, FixState::Check);
}

#[test]
fn deletions_dropped_quotes_markers_and_later_changes_are_shown() {
    let (cues, sides, masked, mut listings) = setup();
    listings[0].fields[0].1 = "月給23万円\n※4月入社".into();
    let mut del = raw(
        "decided",
        "給与補足",
        "※4月入社",
        "",
        2,
        "求人の月給は25万円に上げることにしました",
    );
    let out = check(&[del.clone()], &cues, &masked, &sides, &listings, None);
    assert_eq!(
        out.proposals[0].targets[0].after.as_deref(),
        Some("月給23万円")
    );
    assert!(
        out.proposals[0].reasons.is_empty(),
        "{:?}",
        out.proposals[0].reasons
    );
    // 引用の一部が作り話
    del.quotes.push((2, "賞与は年4回にすると決めました".into()));
    let out = check(&[del.clone()], &cues, &masked, &sides, &listings, None);
    assert_eq!(out.proposals[0].state, FixState::Check);
    assert_eq!(
        out.proposals[0].dropped_quotes,
        ["賞与は年4回にすると決めました"]
    );
    // 「（L1 と同じ）」
    let marker = raw(
        "decided",
        "給与補足",
        "（L1 と同じ）",
        "月給25万円",
        2,
        "求人の月給は25万円に上げることにしました",
    );
    let out = check(&[marker], &cues, &masked, &sides, &listings, None);
    assert_eq!(out.proposals[0].state, FixState::Check);
    // MTG のあとに変わった求人
    listings[0].changed_after = Some("この求人の本文は MTG のあと（12/05）に変わっています".into());
    let out = check(&[del], &cues, &masked, &sides, &listings, None);
    assert!(out.proposals[0].targets[0]
        .reasons
        .iter()
        .any(|r| r.contains("12/05")));
}

#[test]
fn listing_changes_after_the_meeting_are_named() {
    use super::*;
    let start = Some("2026-12-04T01:00:00Z");
    assert!(changed_after(start, Some("2026-12-04T03:00:00Z"), None)
        .unwrap()
        .contains("作られて"));
    assert!(changed_after(
        start,
        Some("2026-11-01T00:00:00Z"),
        Some("2026-12-05T00:00:00Z")
    )
    .unwrap()
    .contains("12/05"));
    assert_eq!(
        changed_after(
            start,
            Some("2026-11-01T00:00:00Z"),
            Some("2026-11-02T00:00:00Z")
        ),
        None
    );
    // 同じ値の書き直しは変更に数えない
    let h = serde_json::json!([
        {"timestamp":"2026-12-06T00:00:00Z","value":"b"},
        {"timestamp":"2026-12-02T00:00:00Z","value":"b"},
        {"timestamp":"2026-11-01T00:00:00Z","value":"a"}
    ]);
    assert_eq!(value_since(&h).as_deref(), Some("2026-12-02T00:00:00Z"));
}

#[test]
fn two_fixes_to_one_field_make_the_same_text_as_the_screen() {
    use super::*;
    let body = "仕事内容：事務\n給与補足：月給23万円\n賞与あり\n";
    let record = Record {
        id: "7".into(),
        properties: [
            ("id_hrhakkaa".to_string(), Some("1".to_string())),
            ("hrh_kyuujinhyou_honbun".to_string(), Some(body.to_string())),
        ]
        .into_iter()
        .collect(),
    };
    let meeting = FixMeeting {
        uuid: "u".into(),
        date: "2026-12-01".into(),
        at: String::new(),
        subject: "定例".into(),
        host: String::new(),
        minutes: String::new(),
        mtg_type: String::new(),
        link_certainty: "高".into(),
    };
    let before = super::super::hrh_copy::fields84(body)["給与補足"].clone();
    let ch = |from: &str, to: &str| HandoffChange {
        field: "給与補足".into(),
        before: before.clone(),
        replace_from: from.into(),
        replace_to: to.into(),
    };
    let out = handoff_file(
        &record,
        &meeting,
        &[
            ch("月給23万円", "月給25万円"),
            ch("", "昇給年1回"),
            ch("月給23万円", "月給24万円"),
        ],
        "t",
    )
    .unwrap();
    let want = apply(
        &apply(&before, "月給23万円", "月給25万円").unwrap(),
        "",
        "昇給年1回",
    )
    .unwrap();
    assert_eq!(out["row"]["給与補足"], want.as_str());
    assert!(want.ends_with("\n昇給年1回"), "{want}");
    // 先の直しで直す元が変わった直しは、黙って捨てずに返す
    assert_eq!(out["not_applied"][0]["replace_to"], "月給24万円");
}

/// ログインなしは 401、テスター以外・社外・要求元の印なしは 403（3 つの API とも）。
#[tokio::test]
async fn the_routes_are_for_testers_only() {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    use tower_sessions::{MemoryStore, SessionManagerLayer};
    for (email, listed, header, status, code) in [
        (None, false, true, 401, "login_required"),
        (
            Some("one@f-a-c.co.jp"),
            false,
            true,
            403,
            "consulting_tester_only",
        ),
        (Some("one@f-a-c.co.jp"), true, false, 403, "csrf_required"),
        (
            Some("one@example.invalid"),
            true,
            true,
            403,
            "job_copy_access_denied",
        ),
    ] {
        let mut state = crate::handlers::admin::contract_tests::test_state(None);
        let config = &mut Arc::get_mut(&mut state).unwrap().config;
        config.allowed_domains = vec!["f-a-c.co.jp".into()];
        if let (true, Some(email)) = (listed, email) {
            config.consulting_testers =
                crate::auth::consulting_testers::ConsultingTesters::from_list(email);
        }
        let app = super::super::router()
            .layer(axum::middleware::from_fn(
                move |session: Session,
                      req: axum::extract::Request,
                      next: axum::middleware::Next| async move {
                    if let Some(email) = email {
                        session.insert(SESSION_USER_KEY, email).await.unwrap();
                        session
                            .insert(SESSION_LOGIN_METHOD_KEY, LOGIN_METHOD_GOOGLE_OIDC)
                            .await
                            .unwrap();
                    }
                    next.run(req).await
                },
            ))
            .layer(SessionManagerLayer::new(MemoryStore::default()))
            .with_state(state);
        for (method, path, body) in [
            ("GET", "/api/fix-from-mtg/meetings?deal=1", None),
            (
                "POST",
                "/api/fix-from-mtg/run",
                Some(json!({"deal_id":"1","uuid":"u"})),
            ),
            (
                "POST",
                "/api/fix-from-mtg/handoff",
                Some(json!({"deal_id":"1","listing_id":"2","meeting_uuid":"u","changes":[]})),
            ),
            (
                "POST",
                "/api/fix-from-mtg/draft/preview",
                Some(json!({"deal_id":"1","listing_id":"2","meeting_uuid":"u","changes":[]})),
            ),
            (
                "POST",
                "/api/fix-from-mtg/draft",
                Some(
                    json!({"deal_id":"1","listing_id":"2","meeting_uuid":"u","changes":[],
                    "base":"published","draft_id":null,"base_revision":"x","preview_hash":"x",
                    "operation_id":"x"}),
                ),
            ),
        ] {
            let mut req = Request::builder().method(method).uri(path);
            if body.is_some() {
                req = req.header("content-type", "application/json");
            }
            if header {
                req = req.header("x-requested-with", "fetch");
            }
            let res = app
                .clone()
                .oneshot(
                    req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status().as_u16(), status, "{path} {email:?}");
            let bytes = axum::body::to_bytes(res.into_body(), 10_000).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap()["code"],
                code,
                "{path}"
            );
        }
    }
}

/// 試しで残した AI の答えを、いまの確かめ方で確かめ直す（明示実行だけ。MiniMax・HubSpot・Zoom を呼ばない）。
/// FIX_TRIAL_OUT のフォルダの `*.json.trace` と `*.json.vtt` を読み、`*.recheck.json` に書く。
#[test]
#[ignore]
fn recheck_saved_trial() {
    use super::*;
    let dir = std::env::var("FIX_TRIAL_OUT").expect("FIX_TRIAL_OUT");
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let path = e.path().display().to_string();
        let Some(base) = path.strip_suffix(".trace") else {
            continue;
        };
        let t: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let vtt = std::fs::read_to_string(format!("{base}.vtt")).unwrap();
        let cues = parse_vtt(&vtt);
        let raws: Vec<Raw> = serde_json::from_value(t["raws"].clone()).unwrap();
        let masked: Vec<String> = serde_json::from_value(t["masked"].clone()).unwrap();
        let sides: BTreeMap<String, Side> = serde_json::from_value(t["sides"].clone()).unwrap();
        let listings: Vec<ListingText> = serde_json::from_value(t["listings"].clone()).unwrap();
        let ng = crate::job_gen::handlers::load_ng_rules().ok();
        let out = check(&raws, &cues, &masked, &sides, &listings, ng.as_ref());
        let base_name = base.strip_suffix(".json").unwrap();
        std::fs::write(
            format!("{base_name}.recheck.json"),
            serde_json::to_string_pretty(&out).unwrap(),
        )
        .unwrap();
        eprintln!(
            "{base_name}: すぐ使える {} / 確かめて {}",
            out.proposals
                .iter()
                .flat_map(|p| &p.targets)
                .filter(|t| t.state == FixState::Ready)
                .count(),
            out.proposals
                .iter()
                .flat_map(|p| &p.targets)
                .filter(|t| t.state == FixState::Check)
                .count()
        );
    }
}

#[test]
fn a_number_the_customer_is_not_sure_of_is_not_ready() {
    let l = vec![listing("L1", "1", "整備スタッフ", "架空県北野市")];
    let raw = Raw {
        status: "decided".into(),
        listing: "L1".into(),
        field: "求める人材".into(),
        from: "経験者".into(),
        to: "経験者（受験は4回目から自己負担）".into(),
        quotes: vec![(2, "四回目からか三回目からか忘れましたけど".into())],
        why: String::new(),
    };
    let out = run_check(
        &[
            ("甲", "求人に資格の受験費用のことを書きますね"),
            ("乙", "四回目からか三回目からか忘れましたけど自腹です"),
        ],
        "甲",
        &l,
        &[raw],
    );
    assert_eq!(out.proposals[0].state, FixState::Check);
    assert!(out.proposals[0].reasons.iter().any(|r| r.contains("忘れ")));
}

/// 弊社の提案への返事は、はっきりした了承が無ければ「確かめてください」。了承のあとの取り消しも見る。
#[test]
fn only_a_clear_yes_makes_our_proposal_ready() {
    let l = vec![listing("L1", "1", "倉庫スタッフ", "架空県架空市")];
    let proposal = "求人の応募資格を未経験歓迎に変えてはどうでしょうか";
    let to_raw = Raw {
        status: "decided".into(),
        listing: "L1".into(),
        field: "求める人材".into(),
        from: "経験者".into(),
        to: "未経験歓迎".into(),
        quotes: vec![(1, proposal.into())],
        why: String::new(),
    };
    let state = |replies: &[&str]| {
        let mut lines = vec![("甲", proposal)];
        lines.extend(replies.iter().map(|r| ("乙", *r)));
        let out = run_check(&lines, "甲", &l, std::slice::from_ref(&to_raw));
        (out.proposals[0].state, out.proposals[0].reasons.clone())
    };
    for reply in [
        "そのままで大丈夫です",
        "経験者のままでお願いします",
        "いらないです、大丈夫です",
        "間に合ってます、大丈夫です",
        "それはちょっと、大丈夫です",
        "一旦社内で確認します、よろしいですか",
        "大丈夫です",
        "はい",
        "わかりました",
    ] {
        let (st, reasons) = state(&[reply]);
        assert_eq!(st, FixState::Check, "{reply} {reasons:?}");
    }
    // 了承のあとの取り消し（続けて話すと 1 発言にまとまる）
    let (st, reasons) = state(&[
        "はい、それでお願いします",
        "やっぱり経験者だけにしてください",
    ]);
    assert_eq!(st, FixState::Check);
    assert!(
        reasons.iter().any(|r| r.contains("取り消す")),
        "{reasons:?}"
    );
    // 弊社の発言を挟んだあとの取り消し
    let lines = [
        ("甲", proposal),
        ("乙", "はい、それでお願いします"),
        ("甲", "承知しました、ほかに直すところはありますか"),
        ("乙", "やっぱり経験者だけにしてください"),
    ];
    let out = run_check(&lines, "甲", &l, std::slice::from_ref(&to_raw));
    assert_eq!(out.proposals[0].state, FixState::Check);
    // はっきりした了承
    for reply in ["はい、それでお願いします", "それでいきましょう"] {
        let (st, reasons) = state(&[reply]);
        assert_eq!(st, FixState::Ready, "{reply} {reasons:?}");
    }
}

/// 同じ直しは 1 件にまとめて当てる求人を並べる。「全部」と言った引用は、勤務地の違いで止めない。
#[test]
fn the_same_fix_is_one_card_and_all_means_all() {
    let l = vec![
        listing("L1", "1", "整備スタッフ", "架空県北野市"),
        listing("L2", "2", "整備スタッフ", "架空県南野市"),
    ];
    let line = r#"{"status":"decided","listings":["L1","L2"],"field":"求める人材","from":"経験者","to":"未経験歓迎","quotes":[{"n":2,"text":"今出している求人は全部未経験歓迎にします"}],"why":""}"#;
    let a = parse_answer(line);
    assert_eq!(a.raws[0].listing, "L1,L2");
    let out = run_check(
        &[
            ("甲", "北野の求人の応募資格の話です"),
            ("乙", "今出している求人は全部未経験歓迎にします"),
        ],
        "甲",
        &l,
        &a.raws,
    );
    assert_eq!(out.proposals.len(), 1);
    let p = &out.proposals[0];
    assert_eq!(p.targets.len(), 2);
    assert_eq!(p.state, FixState::Ready, "{:?}", p.targets);
    // 求人ごとに書いた同じ直しも 1 件にまとめる
    let single = |k: &str| Raw {
        listing: k.into(),
        ..a.raws[0].clone()
    };
    let out = run_check(
        &[
            ("甲", "北野の求人の応募資格の話です"),
            ("乙", "今出している求人は4つとも未経験歓迎にします"),
        ],
        "甲",
        &l,
        &[
            Raw {
                quotes: vec![(2, "今出している求人は4つとも未経験歓迎にします".into())],
                ..single("L1")
            },
            Raw {
                quotes: vec![(2, "今出している求人は4つとも未経験歓迎にします".into())],
                ..single("L2")
            },
        ],
    );
    assert_eq!(out.proposals.len(), 1);
    assert_eq!(out.proposals[0].targets.len(), 2);
    assert_eq!(out.proposals[0].state, FixState::Ready);
}

#[test]
fn an_object_without_a_fix_is_not_an_answer() {
    for bad in ["{}", r#"{"error":"rate limit"}"#, "[{}]"] {
        let a = parse_answer(bad);
        assert!(!a.understood, "{bad:?} {a:?}");
    }
}

/// 新しい文が同じなら、元の文が求人ごとに違っても 1 件にまとめ、求人ごとの元の文で当てる。
#[test]
fn the_same_new_text_with_different_old_texts_is_one_card() {
    let mut a = listing("L1", "1", "整備スタッフ", "架空県北野市");
    let mut b = listing("L2", "2", "整備スタッフ", "架空県北野市");
    a.fields[0].1 = "経験者".into();
    b.fields[0].1 = "経験3年以上".into();
    let raw = |k: &str, from: &str| Raw {
        status: "decided".into(),
        listing: k.into(),
        field: "求める人材".into(),
        from: from.into(),
        to: "未経験歓迎".into(),
        quotes: vec![(2, "どの求人も未経験歓迎の求人にします".into())],
        why: String::new(),
    };
    let out = run_check(
        &[
            ("甲", "応募資格の話です"),
            ("乙", "どの求人も未経験歓迎の求人にします"),
        ],
        "甲",
        &[a, b],
        &[raw("L1", "経験者"), raw("L2", "経験3年以上")],
    );
    assert_eq!(out.proposals.len(), 1);
    let p = &out.proposals[0];
    assert!(!p.same_from);
    let afters: Vec<Option<&str>> = p.targets.iter().map(|t| t.after.as_deref()).collect();
    assert_eq!(afters, [Some("未経験歓迎"), Some("未経験歓迎")]);
    assert_eq!(p.state, FixState::Ready, "{:?}", p.targets);
}

/// 「はい、大丈夫です」だけの返事は、別の話の長い発言が根拠に混じっていても了承にしない。
#[test]
fn a_short_yes_is_not_saved_by_a_long_unrelated_quote() {
    let l = vec![listing("L1", "1", "倉庫スタッフ", "架空県架空市")];
    let out = run_check(
        &[
            ("甲", "求人の応募資格を未経験歓迎に変えてはどうでしょうか"),
            ("乙", "はい、大丈夫です。"),
            ("甲", "資格のお話もお伺いします"),
            ("乙", "仕事に関わる資格の費用はもちろん全部出しています"),
        ],
        "甲",
        &l,
        &[Raw {
            status: "decided".into(),
            listing: "L1".into(),
            field: "求める人材".into(),
            from: "経験者".into(),
            to: "未経験歓迎".into(),
            quotes: vec![
                (2, "はい、大丈夫です。".into()),
                (4, "仕事に関わる資格の費用はもちろん全部出しています".into()),
            ],
            why: String::new(),
        }],
    );
    assert_eq!(out.proposals[0].state, FixState::Check);
}

/// まとめた直しでも、了承は求人ごとに見る。別の求人への「お願いします」で、了承の無い求人を通さない。
#[test]
fn a_yes_for_another_listing_does_not_pass_a_grouped_fix() {
    let l = vec![
        listing("L1", "1", "倉庫スタッフ", "架空県北野市"),
        listing("L2", "2", "倉庫スタッフ", "架空県北野市"),
    ];
    let raw = |k: &str, n: usize, q: &str| Raw {
        status: "decided".into(),
        listing: k.into(),
        field: "求める人材".into(),
        from: "経験者".into(),
        to: "未経験歓迎".into(),
        quotes: vec![(n, q.into())],
        why: String::new(),
    };
    let out = run_check(
        &[
            (
                "甲",
                "一つ目の求人の応募資格を未経験歓迎に変えてはどうでしょうか",
            ),
            ("乙", "はい"),
            (
                "甲",
                "二つ目の求人の応募資格も未経験歓迎に変えてはどうでしょうか",
            ),
            ("乙", "はい、それでお願いします"),
        ],
        "甲",
        &l,
        &[
            raw(
                "L1",
                1,
                "一つ目の求人の応募資格を未経験歓迎に変えてはどうでしょうか",
            ),
            raw(
                "L2",
                3,
                "二つ目の求人の応募資格も未経験歓迎に変えてはどうでしょうか",
            ),
        ],
    );
    assert_eq!(out.proposals.len(), 1);
    let p = &out.proposals[0];
    let by: BTreeMap<&str, &FixTarget> = p
        .targets
        .iter()
        .map(|t| (t.listing_id.as_str(), t))
        .collect();
    assert_eq!(by["1"].state, FixState::Check, "{:?}", by["1"].reasons);
    assert!(
        by["1"].reasons.iter().any(|r| r.contains("了承")),
        "{:?}",
        by["1"].reasons
    );
    assert_eq!(by["2"].state, FixState::Ready, "{:?}", by["2"].reasons);
    assert_eq!(p.state, FixState::Check);
}

/// 長い発言でも、言い切りの言葉が無い・条件付き・別の段取りへの「お願いします」は了承にしない。
#[test]
fn a_long_remark_or_another_errand_is_not_a_yes() {
    let l = vec![listing("L1", "1", "倉庫スタッフ", "架空県架空市")];
    let state = |lines: &[(&str, &str)], n: usize, q: &str| {
        let out = run_check(
            lines,
            "甲",
            &l,
            &[Raw {
                status: "decided".into(),
                listing: "L1".into(),
                field: "求める人材".into(),
                from: "経験者".into(),
                to: "未経験歓迎".into(),
                quotes: vec![(n, q.into())],
                why: String::new(),
            }],
        );
        (out.proposals[0].state, out.proposals[0].reasons.clone())
    };
    for said in [
        "うちは経験者でないと採用しないと思っています",
        "応募資格はもう今ので十分だと思っています",
        "未経験の方でも研修はちゃんとやっているんですよね",
        "応募が来ないなら未経験歓迎にします",
        "とりあえず未経験歓迎にしておいてもらえれば",
        "未経験歓迎にしますけど、様子を見てまた考えます",
    ] {
        let (st, reasons) = state(&[("甲", "求人の応募資格の話です"), ("乙", said)], 2, said);
        assert_eq!(st, FixState::Check, "{said} {reasons:?}");
    }
    // 別の段取りへの「お願いします」
    let proposal = "求人の応募資格を未経験歓迎に変えてはどうでしょうか";
    let (st, reasons) = state(
        &[
            ("甲", proposal),
            ("乙", "次回の打ち合わせの日程もお願いします"),
        ],
        1,
        proposal,
    );
    assert_eq!(st, FixState::Check, "{reasons:?}");
    // 言い切った発言は通す
    let said = "応募資格は未経験歓迎にします";
    let (st, reasons) = state(&[("甲", "求人の応募資格の話です"), ("乙", said)], 2, said);
    assert_eq!(st, FixState::Ready, "{reasons:?}");
}

/// まとめた求人から外した求人は、名前と理由を残す。
#[test]
fn listings_left_out_of_a_grouped_fix_are_named() {
    let mut l = vec![
        listing("L1", "1", "倉庫スタッフ", "架空県北野市"),
        listing("L2", "2", "検品スタッフ", "架空県北野市"),
        listing("L3", "3", "仕分けスタッフ", "架空県北野市"),
    ];
    l[1].fields[0].1 = "資格不問".into();
    l[2].fields.retain(|(k, _)| k != "求める人材");
    let said = "どの求人も応募資格は未経験歓迎にします";
    let out = run_check(
        &[("甲", "求人の応募資格の話です"), ("乙", said)],
        "甲",
        &l,
        &[Raw {
            status: "decided".into(),
            listing: "L1,L2,L3,L9".into(),
            field: "求める人材".into(),
            from: "経験者".into(),
            to: "未経験歓迎".into(),
            quotes: vec![(2, said.into())],
            why: String::new(),
        }],
    );
    let p = &out.proposals[0];
    assert_eq!(p.targets.len(), 1);
    let left: Vec<(&str, &str)> = p
        .left_out
        .iter()
        .map(|x| (x.listing_title.as_str(), x.reason.as_str()))
        .collect();
    assert_eq!(left.len(), 3, "{left:?}");
    assert!(left
        .iter()
        .any(|(t, r)| *t == "L9" && r.contains("ありません")));
    assert!(left
        .iter()
        .any(|(t, r)| *t == "仕分けスタッフ" && r.contains("項目がありません")));
    assert!(left
        .iter()
        .any(|(t, r)| *t == "検品スタッフ" && r.contains("直す元")));
}

/// 給与・「変更の範囲」・【必須】に触る案は、注意を付けて「すぐ使える」にしない。
#[test]
fn salary_scope_and_required_fixes_carry_a_caution() {
    let mut l = listing("L1", "1", "製造スタッフ", "架空県北野市");
    l.fields = vec![
        ("給与".into(), "月給235,000円〜".into()),
        ("給与形態".into(), "月給".into()),
        ("就業場所の変更の範囲".into(), "会社の定める事業所".into()),
        ("応募資格".into(), "【必須】普通免許\n【歓迎】経験者".into()),
        ("勤務地".into(), "架空県北野市".into()),
    ];
    let said = "求人はその内容にします";
    let one = |field: &str, from: &str, to: &str| {
        let out = run_check(
            &[("甲", "求人の条件の話です"), ("乙", said)],
            "甲",
            std::slice::from_ref(&l),
            &[Raw {
                status: "decided".into(),
                listing: "L1".into(),
                field: field.into(),
                from: from.into(),
                to: to.into(),
                quotes: vec![(2, said.into())],
                why: String::new(),
            }],
        );
        out.proposals[0].clone()
    };
    let p = one("給与", "235,000", "215,000");
    assert_eq!(p.state, FixState::Check);
    assert!(
        p.cautions
            .iter()
            .any(|c| c.contains("下限を下げる") && c.contains("235,000円 → 215,000円")),
        "{:?}",
        p.cautions
    );
    let p = one("給与形態", "月給", "年収");
    assert!(
        p.cautions.iter().any(|c| c.contains("月給の求人を年収")),
        "{:?}",
        p.cautions
    );
    assert_eq!(p.state, FixState::Check);
    let p = one("就業場所の変更の範囲", "会社の定める事業所", "北野工場");
    assert!(
        p.cautions
            .iter()
            .any(|c| c.contains("1 つの場所（北野工場）")),
        "{:?}",
        p.cautions
    );
    assert_eq!(p.state, FixState::Check);
    let p = one("応募資格", "普通免許", "実務経験がない方");
    assert!(
        p.cautions.iter().any(|c| c.contains("【必須】")),
        "{:?}",
        p.cautions
    );
    assert_eq!(p.state, FixState::Check);
    // 【歓迎】の欄だけの直しには【必須】の注意を出さない
    let p = one("応募資格", "経験者", "経験者・未経験者");
    assert!(p.cautions.is_empty(), "{:?}", p.cautions);
    assert_eq!(p.state, FixState::Ready, "{:?}", p.reasons);
}

/// 「全部」と言った発言でも、同じ発言に勤務地の名前があれば勤務地の確かめをする。
#[test]
fn all_in_another_sense_does_not_skip_the_place_check() {
    let l = vec![
        listing("L1", "1", "整備スタッフ", "架空県北野市"),
        listing("L2", "2", "整備スタッフ", "架空県南野市"),
    ];
    let said = "南野の求人は未経験歓迎にします、資料は全部送っておきます";
    let out = run_check(
        &[("甲", "求人の応募資格の話です"), ("乙", said)],
        "甲",
        &l,
        &[Raw {
            status: "decided".into(),
            listing: "L1".into(),
            field: "求める人材".into(),
            from: "経験者".into(),
            to: "未経験歓迎".into(),
            quotes: vec![(2, said.into())],
            why: String::new(),
        }],
    );
    assert_eq!(
        out.proposals[0].state,
        FixState::Check,
        "{:?}",
        out.proposals[0].targets
    );
    assert!(!parse_answer(r#"{"status":"error"}"#).understood);
}

/// MTG の文字起こしを使えるのは担当コンサルと管理者だけ（ADR-046）。人・取引は作り物。
#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_and_an_admin_may_use_the_transcript() {
    use super::super::owner_todo;
    use super::super::JobReadService;
    use super::require_deal_access;
    let mut state = super::super::integration_tests::moc_state();
    std::sync::Arc::get_mut(&mut state)
        .unwrap()
        .config
        .admin_emails = vec!["admin@example.test".into()];
    let service = JobReadService::for_test("http://127.0.0.1:1".into());
    // 担当の情報をまだ読めていない間は、管理者だけが通る
    let r = require_deal_access(&state, &service, "100", "owner@example.test").await;
    assert_eq!(r.unwrap_err().1, "deal_access_unknown");
    assert!(
        require_deal_access(&state, &service, "100", "admin@example.test")
            .await
            .is_ok()
    );
    owner_todo::set_snapshot_for_test(
        &service,
        &[
            ("11", "見本 花子", "owner@example.test"),
            ("12", "見本 太郎", "member@example.test"),
        ],
        &[("100", "11")],
    )
    .await;
    for email in ["owner@example.test", "admin@example.test"] {
        assert!(
            require_deal_access(&state, &service, "100", email)
                .await
                .is_ok(),
            "{email}"
        );
    }
    let r = require_deal_access(&state, &service, "100", "member@example.test").await;
    assert_eq!(r.unwrap_err().1, "deal_not_yours");
}
