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
    assert_eq!(p.state, FixState::Ready, "{:?}", p.reasons);
    assert_eq!(p.after.as_deref(), Some("月給25万円"));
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
    assert!(out.proposals.iter().any(|p| p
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
        match make(&service, deal, meeting).await {
            Ok(r) => {
                std::fs::write(&file, serde_json::to_string_pretty(&r).unwrap()).unwrap();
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
        after: "月給25万円".into(),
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
