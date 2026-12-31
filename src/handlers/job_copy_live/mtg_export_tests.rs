//! MTG の予定の書き出しの試験（架空の値だけ。通信しない）。
use super::*;
use crate::handlers::job_copy_live::listings::tools::mtg_reminder::{
    CallRef, DealCard, DealRef, Gap, Item, ItemFrom, ItemState, MailRef, MeetingSource,
    ReminderCounts, UnlinkedZoom, Upcoming, Who,
};
use crate::handlers::job_copy_live::listings::tools::AskChoice;

/// 出力に出てはいけない文字の目印（架空）。
const MARKS: [&str; 8] = [
    "目印ア社",
    "目印イ取引",
    "目印ウ担当",
    "目印エ件名",
    "目印オ議事",
    "目印カメール",
    "目印キ注記",
    "目印クリンク",
];

const EXPORTED_AT: &str = "2026-12-28T09:00:00+09:00";

fn source(kind: SourceKind) -> MeetingSource {
    MeetingSource {
        kind,
        detail: format!("{kind:?} の説明 目印エ件名"),
        how: format!("{kind:?} の当て方 目印キ注記"),
    }
}

fn upcoming(date: &str, time: Option<&str>, kinds: &[SourceKind]) -> Upcoming {
    Upcoming {
        date: date.to_string(),
        time: time.map(str::to_string),
        sources: kinds.iter().map(|k| source(*k)).collect(),
    }
}

/// 会社・取引名・担当名・URL・議事・メール・注記に目印を入れたカード。
fn card(deal_id: &str, upcoming: Vec<Upcoming>) -> DealCard {
    DealCard {
        deal_id: deal_id.to_string(),
        deal_name: "目印イ取引".into(),
        company: "目印ア社".into(),
        owner_name: "目印ウ担当".into(),
        hubspot_url: "https://example.invalid/目印クリンク/deal".into(),
        page_url: "/app/job-copy?deal=目印クリンク".into(),
        upcoming,
        last_mtg: Some("2026-12-01".into()),
        minutes_date: Some("2026-12-01".into()),
        minutes_note: "目印オ議事".into(),
        items: vec![Item {
            from: ItemFrom::Minutes,
            said_on: "2026-12-01".into(),
            text: "目印オ議事".into(),
            who: Who::Ours,
            who_raw: "目印ウ担当".into(),
            due: Some("2026-12-20".into()),
            due_raw: "目印オ議事".into(),
            due_next_mtg: false,
            overdue: true,
            state: ItemState::Recorded,
            evidence: Some("目印カメール".into()),
            quote: Some("目印オ議事".into()),
            basis: Some("目印オ議事".into()),
            link: Some("https://example.invalid/目印クリンク/item".into()),
            link_label: "目印クリンク".into(),
            stale: Some("目印キ注記".into()),
            limit: Some("目印キ注記".into()),
            event: false,
            old: true,
            mark: String::new(),
        }],
        hidden_items: None,
        mails: vec![MailRef {
            date: "2026-12-02".into(),
            direction: "sent".into(),
            kind: "目印カメール".into(),
            subject: "目印カメール".into(),
            subject_hidden: false,
            link: Some("https://example.invalid/目印クリンク/mail".into()),
        }],
        applicant_mails: 2,
        unsummarized_calls: vec![CallRef {
            date: "2026-12-03".into(),
            secs: 120,
            link: Some("https://example.invalid/目印クリンク/call".into()),
        }],
        unsummarized_count: 1,
        indeed: None,
    }
}

/// 答えの隅々まで目印を入れた、ready の答え。
fn answer_with_marks() -> ReminderAnswer {
    let deal_ref = |id: &str, next: Option<&str>| DealRef {
        deal_id: id.to_string(),
        deal_name: "目印イ取引".into(),
        company: "目印ア社".into(),
        owner_name: "目印ウ担当".into(),
        page_url: "/app/job-copy?deal=目印クリンク".into(),
        action_date: Some("2026-12-29".into()),
        next_mtg: next.map(str::to_string),
    };
    ReminderAnswer {
        status: ReminderStatus::Ready,
        today: "2026-12-28".into(),
        to: "2027-01-10".into(),
        days: 14,
        owner_label: "目印ウ担当".into(),
        owner: "all".into(),
        owners: vec![AskChoice {
            id: "1".into(),
            label: "目印ウ担当".into(),
            note: "目印キ注記".into(),
        }],
        cards: vec![card(
            "9001",
            vec![upcoming("2026-12-30", Some("14:00"), &[SourceKind::Zoom])],
        )],
        counts: ReminderCounts {
            deals: 3,
            with_meeting: 1,
            later_only: 1,
            unknown: 1,
            unknown_with_action: 1,
            from_zoom: 1,
            from_minutes: 0,
            from_mail: 0,
        },
        unknown_deals: vec![deal_ref("9002", None)],
        later_deals: vec![deal_ref("9003", Some("2027-02-01"))],
        unlinked_zoom: vec![UnlinkedZoom {
            date: "2026-12-31".into(),
            time: Some("10:00".into()),
            topic: "目印エ件名".into(),
            host_name: "目印ウ担当".into(),
            reason: "目印キ注記".into(),
        }],
        notes: vec!["目印キ注記".into(), "目印ウ担当".into()],
        gaps: vec![Gap {
            what: "目印キ注記".into(),
            plans: true,
        }],
        data_day: chrono::NaiveDate::from_ymd_opt(2026, 12, 25),
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("フォルダの一覧")
        .map(|e| e.expect("項目").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// カードの予定を（日, 時刻）で並べる。
fn plan(c: &Card) -> Vec<(&str, Option<&str>)> {
    c.upcoming
        .iter()
        .map(|u| (u.date.as_str(), u.time.as_deref()))
        .collect()
}

#[test]
fn 写した形には会社_取引名_担当名_件名_url_注記の目印が出ない() {
    let (doc, summary) = build(&answer_with_marks(), EXPORTED_AT);
    let text = serde_json::to_string(&doc).expect("JSON");
    for mark in MARKS {
        assert!(!text.contains(mark), "{mark} が残っている: {text}");
    }
    // 形は仕様の例と同じ（項目が増えたらここで落ちる）。
    assert_eq!(
        text,
        concat!(
            r#"{"status":"ready","today":"2026-12-28","to":"2027-01-10","days":14,"#,
            r#""exported_at":"2026-12-28T09:00:00+09:00","#,
            r#""counts":{"deals":3,"with_meeting":1,"later_only":1,"unknown":1,"#,
            r#""from_zoom":1,"from_minutes":0,"from_mail":0},"#,
            r#""unlinked_zoom":1,"notes":2,"#,
            r#""cards":[{"deal_id":"9001","upcoming":[{"date":"2026-12-30","time":"14:00","#,
            r#""sources":[{"kind":"zoom"}]}]}]}"#,
        )
    );
    assert_eq!(
        summary,
        ExportSummary {
            cards: 1,
            upcoming: 1,
            zoom: 1,
            minutes: 0,
            mail: 0,
            unlinked_zoom: 1,
            notes: 2,
        }
    );
}

#[test]
fn 予定が無いカードを落とし_カードは日_取引id_予定は日_時刻の順にする() {
    let answer = ReminderAnswer {
        cards: vec![
            card(
                "9002",
                vec![
                    upcoming("2027-01-05", Some("10:00"), &[SourceKind::Minutes]),
                    upcoming("2026-12-30", None, &[SourceKind::Mail, SourceKind::Zoom]),
                ],
            ),
            card(
                "9001",
                vec![upcoming("2026-12-30", Some("14:00"), &[SourceKind::Zoom])],
            ),
            card("9003", vec![]),
            card(
                "9004",
                vec![
                    upcoming("2026-12-30", Some("09:00"), &[SourceKind::Zoom]),
                    upcoming("2026-12-30", None, &[SourceKind::Mail]),
                ],
            ),
        ],
        ..Default::default()
    };
    let (doc, summary) = build(&answer, EXPORTED_AT);
    let ids: Vec<&str> = doc.cards.iter().map(|c| c.deal_id.as_str()).collect();
    assert_eq!(ids, ["9001", "9002", "9004"]);
    assert_eq!(plan(&doc.cards[0]), [("2026-12-30", Some("14:00"))]);
    assert_eq!(
        plan(&doc.cards[1]),
        [("2026-12-30", None), ("2027-01-05", Some("10:00"))]
    );
    assert_eq!(
        plan(&doc.cards[2]),
        [("2026-12-30", None), ("2026-12-30", Some("09:00"))]
    );
    // 時刻が分からない予定は null。
    let text = serde_json::to_string(&doc).expect("JSON");
    assert!(
        text.contains(
            r#"{"date":"2026-12-30","time":null,"sources":[{"kind":"mail"},{"kind":"zoom"}]}"#
        ),
        "{text}"
    );
    assert_eq!((summary.cards, summary.upcoming), (3, 5));
    assert_eq!((summary.zoom, summary.minutes, summary.mail), (3, 1, 2));
}

#[test]
fn 書き出すと既存のファイルを置き換え_権限600で_一時ファイルは残らない() {
    let dir = tempfile::tempdir().expect("一時フォルダ");
    let out = dir.path().join("mtg.json");
    std::fs::write(&out, "前の内容").expect("前のファイル");
    let answer = answer_with_marks();
    let summary = export_answer(&out, &answer, EXPORTED_AT).expect("書き出し");
    let (doc, _) = build(&answer, EXPORTED_AT);
    assert_eq!(
        std::fs::read_to_string(&out).expect("読み直し"),
        serde_json::to_string(&doc).expect("JSON")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&out).expect("属性").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    assert_eq!(names(dir.path()), ["mtg.json"]);
    assert_eq!(summary.cards, 1);
}

#[test]
fn 途中で失敗したら前のファイルを残し_一時ファイルを残さない() {
    let answer = answer_with_marks();

    // 出力先がフォルダだと置き換えられない。
    let dir = tempfile::tempdir().expect("一時フォルダ");
    let out = dir.path().join("out");
    std::fs::create_dir(&out).expect("フォルダ");
    std::fs::write(out.join("keep.txt"), "残す").expect("中のファイル");
    let err = export_answer(&out, &answer, EXPORTED_AT).expect_err("置き換えられない");
    assert_eq!(err.code(), 1);
    assert_eq!(
        std::fs::read_to_string(out.join("keep.txt")).expect("読み直し"),
        "残す"
    );
    assert_eq!(names(dir.path()), ["out"]);
    assert_eq!(names(&out), ["keep.txt"]);

    // 出力先のフォルダが無ければ何も作らない。
    let dir = tempfile::tempdir().expect("一時フォルダ");
    let out = dir.path().join("missing").join("mtg.json");
    let err = export_answer(&out, &answer, EXPORTED_AT).expect_err("書けない");
    assert_eq!(err.code(), 1);
    assert!(names(dir.path()).is_empty());

    // 一時ファイルを作れないときは、前のファイルをそのまま残す。
    let dir = tempfile::tempdir().expect("一時フォルダ");
    let out = dir.path().join("mtg.json");
    std::fs::write(&out, "前の内容").expect("前のファイル");
    let tmp = dir.path().join(".mtg.json.fixed.tmp");
    std::fs::create_dir(&tmp).expect("一時ファイルの場所");
    assert!(write_replacing_as(&tmp, &out, "新しい内容".as_bytes()).is_err());
    assert_eq!(std::fs::read_to_string(&out).expect("読み直し"), "前の内容");
    assert!(tmp.is_dir());
}

#[tokio::test]
async fn 呼び出しが5分を過ぎたら終了コード1で前のファイルはそのまま() {
    let dir = tempfile::tempdir().expect("一時フォルダ");
    let out = dir.path().join("mtg.json");
    std::fs::write(&out, "前の内容").expect("前のファイル");
    // 終わらない呼び出しと、待ちを 1 ミリ秒に差し替えた関数（5 分待たない）。
    let result = attempt(
        &out,
        std::future::pending::<Result<ReminderAnswer, ToolError>>(),
        |_| Duration::from_millis(1),
    )
    .await;
    let Attempt::Failed(error) = result else {
        panic!("時間切れで終わらない");
    };
    assert_eq!(error.code(), 1);
    assert_eq!(error.message(), "予定を集めるのに 5 分を過ぎました");
    assert_eq!(std::fs::read_to_string(&out).expect("読み直し"), "前の内容");
    assert_eq!(names(dir.path()), ["mtg.json"]);
    // 答えが返れば、時間切れにならずに書き換える。
    let written = attempt(&out, std::future::ready(Ok(answer_with_marks())), |_| {
        Duration::from_millis(1)
    })
    .await;
    assert!(matches!(written, Attempt::Written(_)));
    assert!(std::fs::read_to_string(&out)
        .expect("読み直し")
        .starts_with(r#"{"status":"ready""#));
}

#[test]
fn readyでない答えでは書かない() {
    let dir = tempfile::tempdir().expect("一時フォルダ");
    let out = dir.path().join("mtg.json");
    std::fs::write(&out, "前の内容").expect("前のファイル");
    for status in [ReminderStatus::Preparing, ReminderStatus::Cannot] {
        let mut answer = answer_with_marks();
        answer.status = status;
        let err = export_answer(&out, &answer, EXPORTED_AT).expect_err("書かない");
        assert_eq!(err.code(), 1);
        for mark in MARKS {
            assert!(!err.message().contains(mark), "{mark} が理由に出ている");
        }
        assert_eq!(std::fs::read_to_string(&out).expect("読み直し"), "前の内容");
        assert_eq!(names(dir.path()), ["mtg.json"]);
    }
}
