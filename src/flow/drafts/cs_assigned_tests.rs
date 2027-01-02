//! cs_assigned（2-8）の試験。値はすべて架空（会社名・担当名・メールは作ったもの）。

use std::collections::BTreeSet;

use super::super::listing_status::tests::fake;
use super::*;

/// 休みは曜日のみ（試験で日付を固定するための暦）
fn no_holidays() -> BusinessCalendar {
    BusinessCalendar::new(BTreeSet::new(), BTreeSet::new())
}

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("日付")
}

fn clock(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).expect("時刻")
}

fn at(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).expect("日時")
}

fn busy(d: &str, hhmm: &str, minutes: Option<u32>) -> Busy {
    Busy {
        start: at(&format!("{d}T{hhmm}:00+09:00")),
        minutes,
        topic: "合成の予定".into(),
    }
}

fn task() -> FlowTask {
    FlowTask {
        key: "J17b:9001:1767225600".into(),
        junction: "J17b".into(),
        junction_label: "担当決定の連絡".into(),
        step_from: "CS の担当が決まった".into(),
        action: "顧客へ担当決定を知らせて初回 MTG の日を決める".into(),
        assignee_email: Some("cs@example.com".into()),
        assignee_name: Some("担当 一郎".into()),
        assignee_missing: false,
        assignee_source: super::super::super::AssigneeSource::DealField,
        has_draft: true,
        object_type: super::super::super::FlowObjectType::Deal,
        object_id: "9001".into(),
        title: "合成会社の案件".into(),
        started_at: "2026-12-14T09:00:00+09:00".into(),
        due_on: "2026-12-15".into(),
        overdue_days: 0,
        count: None,
        carried_count: None,
        meeting_on: None,
        ends_on: None,
        can_mark_done: false,
        hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/9001/".into(),
        app_url: Some("/app/job-copy?deal=9001".into()),
    }
}

fn defaults() -> Resolved {
    Resolved {
        slots: parse_slots(&(SLOTS.default)()).expect("既定の候補日の出し方"),
        subject: (MAIL_SUBJECT.default)().as_str().unwrap().to_string(),
        body: (MAIL_BODY.default)().as_str().unwrap().to_string(),
    }
}

fn inputs(zoom: ZoomState) -> Inputs {
    Inputs {
        consultant_id: Some("301".into()),
        contract_start: Some(day(2026, 12, 21)),
        company: Some("合成会社".into()),
        contacts: vec!["customer@example.com".into()],
        contacts_truncated: false,
        owner_name: Some("担当 一郎".into()),
        zoom,
        record: None,
        records_unread: false,
        now: at("2026-12-14T09:00:00+09:00"),
    }
}

// ---------------------------------------------------------------------------
// 候補日
// ---------------------------------------------------------------------------

#[test]
fn 候補日は1日1枠で契約開始日の前後10営業日から3つ出る() {
    let (slots, warnings) = plan_slots(
        &SlotSpec::default(),
        &calendar(&[]),
        day(2026, 12, 21),
        &[
            // 12/14 は 09:00〜18:00 が塞がっている
            busy("2026-12-14", "09:00", Some(540)),
            // 12/15 は 09:00〜10:00 だけ（10:00 の枠は空いている）
            busy("2026-12-15", "09:00", Some(60)),
            // 12/16 は 3 つの開始時刻が全部塞がっている
            busy("2026-12-16", "10:00", Some(60)),
            busy("2026-12-16", "14:00", Some(60)),
            busy("2026-12-16", "16:00", Some(60)),
        ],
        at("2026-12-14T09:00:00+09:00"),
    );
    assert_eq!(
        slots,
        vec![
            Slot {
                day: day(2026, 12, 15),
                start: clock(10, 0),
                minutes: 60
            },
            Slot {
                day: day(2026, 12, 17),
                start: clock(10, 0),
                minutes: 60
            },
            Slot {
                day: day(2026, 12, 18),
                start: clock(10, 0),
                minutes: 60
            },
        ]
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(slots[0].label(), "2026年12月15日（火）10:00〜11:00");
    assert_eq!(slots[1].label(), "2026年12月17日（木）10:00〜11:00");
}

#[test]
fn 長さ不明の予定がある日は候補から外してwarningsに出す() {
    let (slots, warnings) = plan_slots(
        &SlotSpec::default(),
        &calendar(&[]),
        day(2026, 12, 21),
        &[busy("2026-12-15", "09:00", None)],
        at("2026-12-14T09:00:00+09:00"),
    );
    let days: Vec<NaiveDate> = slots.iter().map(|s| s.day).collect();
    assert_eq!(
        days,
        vec![day(2026, 12, 14), day(2026, 12, 16), day(2026, 12, 17)]
    );
    assert_eq!(
        warnings,
        vec!["長さが分からない Zoom の予定が 1 日ぶんあり、その日は候補から外しました".to_string()]
    );
}

#[test]
fn 候補が設定の件数に満たなければwarningsに出す() {
    let spec = SlotSpec {
        before: 0,
        after: 0,
        ..SlotSpec::default()
    };
    let (slots, warnings) = plan_slots(
        &spec,
        &calendar(&[]),
        day(2026, 12, 15),
        &[],
        at("2026-12-14T09:00:00+09:00"),
    );
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].day, day(2026, 12, 15));
    assert_eq!(
        warnings,
        vec!["候補日は 1 件しか出せませんでした（設定は 3 件）".to_string()]
    );
}

#[test]
fn 前後がすべて過去なら候補は出さない() {
    let (slots, warnings) = plan_slots(
        &SlotSpec::default(),
        &calendar(&[]),
        day(2026, 11, 2),
        &[],
        at("2026-12-14T09:00:00+09:00"),
    );
    assert!(slots.is_empty());
    assert_eq!(
        warnings,
        vec![
            "契約開始日の前後 10 営業日（設定）がすべて過去のため、候補日は出せません".to_string()
        ]
    );
}

#[test]
fn 契約開始日が先なら窓は契約開始日の10営業日前から始まる() {
    // 休みは曜日のみ（既定の決まりの表の休みは次の試験で見る。表に祝日が入ると日付がずれるため）
    let (slots, warnings) = plan_slots(
        &SlotSpec::default(),
        &no_holidays(),
        day(2027, 1, 20),
        &[],
        at("2026-12-14T09:00:00+09:00"),
    );
    let days: Vec<NaiveDate> = slots.iter().map(|s| s.day).collect();
    // 1/20（水）から 10 営業日前の 1/6（水）から
    assert_eq!(
        days,
        vec![day(2027, 1, 6), day(2027, 1, 7), day(2027, 1, 8)]
    );
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn 既定の決まりの表の休みは候補から外れる() {
    let cal = calendar(&[]);
    let spec = SlotSpec {
        before: 0,
        after: 20,
        count: 10,
        ..SlotSpec::default()
    };
    let (slots, _) = plan_slots(
        &spec,
        &cal,
        day(2026, 12, 28),
        &[],
        at("2026-12-28T09:00:00+09:00"),
    );
    let days: Vec<NaiveDate> = slots.iter().map(|s| s.day).collect();
    assert_eq!(days.len(), 10, "{days:?}");
    // 候補は全部、その暦の営業日
    assert!(days.iter().all(|d| cal.is_business_day(*d)), "{days:?}");
    // 年末年始（既定の表の休み）には出さない。12/28 の次は 1/4
    for skipped in [
        day(2026, 12, 29),
        day(2026, 12, 30),
        day(2026, 12, 31),
        day(2027, 1, 1),
        day(2027, 1, 2),
        day(2027, 1, 3),
    ] {
        assert!(
            !days.contains(&skipped),
            "{skipped} が候補に出ている: {days:?}"
        );
    }
    assert_eq!(days[0], day(2026, 12, 28));
    assert_eq!(days[1], day(2027, 1, 4));
}

#[test]
fn zoomを読んだ範囲より後の日は候補にしない() {
    // 今日（12/14）から 60 日目より後の予定は読んでいないので、2/11 より後の日は空きか分からない
    let (slots, warnings) = plan_slots(
        &SlotSpec {
            before: 0,
            ..SlotSpec::default()
        },
        &no_holidays(),
        day(2027, 2, 10),
        &[],
        at("2026-12-14T09:00:00+09:00"),
    );
    let days: Vec<NaiveDate> = slots.iter().map(|s| s.day).collect();
    assert_eq!(days, vec![day(2027, 2, 10), day(2027, 2, 11)]);
    assert!(warnings.contains(
        &"Zoom の予定を見ているのは 2027年02月11日 までのため、それより後の日は候補にしていません"
            .to_string()
    ));
}

#[test]
fn 契約開始日がzoomを読んだ範囲より先なら候補は出さない() {
    let (slots, warnings) = plan_slots(
        &SlotSpec::default(),
        &no_holidays(),
        day(2027, 6, 1),
        &[],
        at("2026-12-14T09:00:00+09:00"),
    );
    assert!(slots.is_empty());
    assert_eq!(
        warnings,
        vec![
            "Zoom の予定を見ているのは 2027年02月11日 までのため、それより後の日は候補にしていません"
                .to_string()
        ]
    );
}

#[test]
fn 今日始まる枠と今から始まる枠は出さない() {
    let (slots, _) = plan_slots(
        &SlotSpec::default(),
        &calendar(&[]),
        day(2026, 12, 21),
        &[],
        at("2026-12-14T11:00:00+09:00"),
    );
    // 10:00 はもう過ぎている。14:00 から
    assert_eq!(slots[0].day, day(2026, 12, 14));
    assert_eq!(slots[0].start, clock(14, 0));
}

#[test]
fn 設定の休みは候補から外れる() {
    let spec = SlotSpec {
        holidays: vec!["2026-12-15".into()],
        ..SlotSpec::default()
    };
    let (slots, _) = plan_slots(
        &spec,
        &calendar(&spec.holidays),
        day(2026, 12, 21),
        &[],
        at("2026-12-14T09:00:00+09:00"),
    );
    let days: Vec<NaiveDate> = slots.iter().map(|s| s.day).collect();
    assert_eq!(
        days,
        vec![day(2026, 12, 14), day(2026, 12, 16), day(2026, 12, 17)]
    );
}

// ---------------------------------------------------------------------------
// 設定の検査
// ---------------------------------------------------------------------------

#[test]
fn 既定の候補日の出し方を読める() {
    let spec = parse_slots(&(SLOTS.default)()).expect("既定");
    assert_eq!(spec, SlotSpec::default());
    assert_eq!(spec.before, 10);
    assert_eq!(spec.after, 10);
    assert_eq!(spec.count, 3);
    assert_eq!(spec.minutes, 60);
    assert_eq!(
        spec.start_times,
        vec![clock(10, 0), clock(14, 0), clock(16, 0)]
    );
    assert!(spec.holidays.is_empty());
}

#[test]
fn 候補日の出し方の形を検査する() {
    let bad = |v: Value| parse_slots(&v).expect_err("通してはいけない");
    assert!(bad(json!("10")).contains("オブジェクト"));
    assert!(bad(json!({"count": 3, "unknown": 1})).contains("未知の項目「unknown」"));
    assert!(bad(json!({"count": 0})).contains("count は 1〜10"));
    assert!(bad(json!({"count": 11})).contains("count は 1〜10"));
    assert!(bad(json!({"count": 1.5})).contains("count は 1〜10"));
    assert!(bad(json!({"minutes": 5})).contains("minutes は 15〜240"));
    assert!(bad(json!({"start_times": []})).contains("start_times"));
    assert!(bad(json!({"start_times": ["25:00"]})).contains("時刻「25:00」"));
    assert!(bad(json!({"start_times": [10]})).contains("start_times"));
    assert!(bad(json!({"holidays": ["13-01"]})).contains("休みの日「13-01」"));
    assert!(bad(json!({"holidays": "12-29"})).contains("holidays"));
    assert!(bad(json!({"business_days_before": 61})).contains("business_days_before"));
    // 休みは YYYY-MM-DD と MM-DD のどちらも書ける
    let ok = parse_slots(&json!({"holidays": ["12-29", "2026-12-30"]})).expect("休み");
    assert_eq!(
        ok.holidays,
        vec!["12-29".to_string(), "2026-12-30".to_string()]
    );
    // 設定の検査（保存の前）も同じ
    assert!((SLOTS.check)(&json!({"count": 0})).is_err());
    assert!((SLOTS.check)(&(SLOTS.default)()).is_ok());
}

// ---------------------------------------------------------------------------
// Zoom の読み方
// ---------------------------------------------------------------------------

#[test]
fn zoomの1ページから日時のある会議だけ取る() {
    let v = json!({"meetings": [
        {"id": 1, "topic": "合成の会議A", "start_time": "2026-12-15T01:00:00Z", "duration": 60},
        {"id": 2, "topic": "定期の会議", "type": 3},
        {"id": 3, "topic": "昨日の会議", "start_time": "2026-12-13T01:00:00Z", "duration": 30},
        {"id": 4, "topic": "長さが無い会議", "start_time": "2026-12-16T01:00:00Z"},
        {"id": 5, "topic": "先の会議", "start_time": "2027-03-01T01:00:00Z", "duration": 60},
        {"id": 6, "topic": "長さ0の会議", "start_time": "2026-12-17T01:00:00Z", "duration": 0}
    ]});
    let out = busy_from_page(&v, at("2026-12-14T09:00:00+09:00"));
    assert_eq!(
        out,
        vec![
            Busy {
                start: at("2026-12-15T10:00:00+09:00"),
                minutes: Some(60),
                topic: "合成の会議A".into()
            },
            Busy {
                start: at("2026-12-16T10:00:00+09:00"),
                minutes: None,
                topic: "長さが無い会議".into()
            },
            Busy {
                start: at("2026-12-17T10:00:00+09:00"),
                minutes: None,
                topic: "長さ0の会議".into()
            },
        ]
    );
}

#[test]
fn zoomの応答の状態() {
    assert_eq!(zoom_status(200), Ok(()));
    assert_eq!(zoom_status(404), Err(ZoomState::NotUsing));
    assert_eq!(
        zoom_status(500),
        Err(ZoomState::Failed("Zoom が 500 を返しました".into()))
    );
}

#[test]
fn 担当者の氏名は姓_名の順にする() {
    // 顧客あての文に入るので、姓（lastName）を先にする（求人・アポへ写す担当名と同じ形）
    assert_eq!(
        owner_name_of(&json!({"firstName": "一郎", "lastName": "担当"})).as_deref(),
        Some("担当一郎")
    );
    assert_eq!(
        owner_name_of(&json!({"firstName": "  ", "lastName": ""})),
        None
    );
    assert_eq!(owner_name_of(&json!({})), None);
}

// ---------------------------------------------------------------------------
// 組み立て
// ---------------------------------------------------------------------------

fn field<'a>(draft: &'a FlowDraft, label: &str) -> &'a FlowDraftField {
    draft
        .fields
        .iter()
        .find(|f| f.label == label)
        .unwrap_or_else(|| panic!("欄「{label}」が無い"))
}

#[test]
fn 候補日つきの下書きと予定日の記録の欄を出す() {
    let out = assemble(&task(), &inputs(ZoomState::Read(vec![])), &defaults());
    assert_eq!(out.len(), 2);
    let (mail, record) = (&out[0], &out[1]);
    assert_eq!(mail.id, "mail");
    assert_eq!(mail.kind, FlowDraftKind::Mail);
    assert_eq!(record.id, "record");
    assert_eq!(record.kind, FlowDraftKind::Fields);

    let m = mail.mail.as_ref().expect("宛先と件名");
    assert_eq!(m.to, vec!["customer@example.com".to_string()]);
    assert!(m.cc.is_empty());
    assert_eq!(
        m.subject,
        "合成会社 担当のご挨拶と初回お打ち合わせのご希望日"
    );
    let body = mail.body_text.as_deref().expect("本文");
    assert!(body.starts_with("合成会社 御中"), "{body}");
    assert!(body.contains("担当 一郎"));
    assert!(body.contains("契約開始日は 2026年12月21日 です"));
    assert!(
        body.contains(
            "・2026年12月14日（月）10:00〜11:00\n・2026年12月15日（火）10:00〜11:00\n・2026年12月16日（水）10:00〜11:00"
        ),
        "{body}"
    );
    assert!(!body.contains('{'), "値の無い差し込みが残っている: {body}");
    // 送らない・書かない
    assert!(mail.would_write.is_empty() && mail.would_send.is_empty() && mail.switch.is_none());
    assert_eq!(
        mail.warnings[0],
        "空いている枠は Zoom の予定だけで見ています。社内の会議など、Zoom に無い予定は分かりません。"
    );
    assert_eq!(mail.warnings.len(), 1, "{:?}", mail.warnings);
    assert_eq!(field(mail, "担当").current.as_deref(), Some("担当 一郎"));
    assert_eq!(
        field(mail, "契約開始日").current.as_deref(),
        Some("2026年12月21日")
    );
    assert_eq!(field(mail, "会社名").current.as_deref(), Some("合成会社"));
    assert_eq!(
        field(mail, "宛先").current.as_deref(),
        Some("customer@example.com")
    );
    assert_eq!(
        mail.sources[0].url.as_deref(),
        Some("https://app.hubspot.com/contacts/23708633/record/0-3/9001/")
    );
    assert_eq!(mail.sources[1].label, "担当の Zoom の「これからの会議」");
    assert_eq!(
        mail.sources[1].at.as_deref(),
        Some("2026-12-14T09:00:00+09:00")
    );

    assert_eq!(
        field(record, "初回 MTG の予定日").current.as_deref(),
        Some("未入力")
    );
    assert!(record.warnings.is_empty());
    assert!(record.would_write.is_empty() && record.switch.is_none());
}

#[test]
fn 記録を読めなかったときは予定日を未入力と言わない() {
    let mut input = inputs(ZoomState::NotConfigured);
    input.records_unread = true;
    let out = assemble(&task(), &input, &defaults());
    let record = &out[1];
    assert_eq!(
        field(record, "初回 MTG の予定日").current.as_deref(),
        Some("読めませんでした")
    );
    assert_eq!(
        record.warnings,
        vec!["HR_HR 側の記録を読めませんでした。予定日が入っていないとは限りません。".to_string()]
    );
}

#[test]
fn zoomを読めない日は候補を出さずそう書く() {
    for (state, warning) in [
        (
            ZoomState::NotConfigured,
            "Zoom の設定が無いため、候補日は出していません。",
        ),
        (
            ZoomState::NotUsing,
            "担当は Zoom を使っていないため、空いている枠が分かりません。候補日は出していません。",
        ),
        (
            ZoomState::Failed("Zoom が 500 を返しました".into()),
            "Zoom が 500 を返しました。候補日は出していません。",
        ),
        (
            ZoomState::NoOwner,
            "取引の担当（consultant）と担当者のメールが読めなかったため、候補日は出していません。",
        ),
    ] {
        let out = assemble(&task(), &inputs(state), &defaults());
        let mail = &out[0];
        let body = mail.body_text.as_deref().expect("本文");
        assert!(body.contains("（候補日をここに入れてください）"), "{body}");
        assert!(!body.contains("・2026年"), "{body}");
        assert!(
            mail.warnings.iter().any(|w| w == warning),
            "{warning} が無い: {:?}",
            mail.warnings
        );
        // Zoom だけで見ているという注意は、候補が無い日でも出す
        assert!(mail.warnings[0].contains("Zoom の予定だけで見ています"));
    }
}

#[test]
fn 契約開始日が無ければ候補は出さない() {
    let mut input = inputs(ZoomState::Read(vec![]));
    input.contract_start = None;
    let out = assemble(&task(), &input, &defaults());
    let mail = &out[0];
    assert!(mail
        .body_text
        .as_deref()
        .unwrap()
        .contains("（候補日をここに入れてください）"));
    assert!(mail
        .warnings
        .iter()
        .any(|w| w == "取引に契約開始日が無いため、候補日は出していません。"));
    assert_eq!(
        field(mail, "契約開始日").current.as_deref(),
        Some("（契約開始日を確認してください）")
    );
}

#[test]
fn 記録の値が日付でなければwarningsに出す() {
    let record = |value: &str| FlowRecordValue {
        deal_id: "9001".into(),
        kind: "first_mtg_date".into(),
        sub_id: String::new(),
        value: value.into(),
        by: "cs@example.com".into(),
        at: "2026-12-20T10:00:00+09:00".into(),
    };
    let mut input = inputs(ZoomState::Read(vec![]));
    input.record = Some(record("2026-12-22"));
    let out = assemble(&task(), &input, &defaults());
    assert_eq!(
        field(&out[1], "初回 MTG の予定日").current.as_deref(),
        Some("2026-12-22（cs@example.com・2026-12-20T10:00:00+09:00）")
    );
    assert!(out[1].warnings.is_empty());
    // 予定日が入った後の行 (J19d) では、候補日の文をいつ使うかを先頭に出す
    assert!(out[0].warnings[0].contains("（2026-12-22）がもう入っています"));

    input.record = Some(record("12月22日"));
    let out = assemble(&task(), &input, &defaults());
    assert_eq!(
        field(&out[1], "初回 MTG の予定日").current.as_deref(),
        Some("12月22日（日付として読めません）")
    );
    assert_eq!(
        out[1].warnings,
        vec!["初回 MTG の予定日の記録が日付として読めません。入れ直してください。".to_string()]
    );
}

#[test]
fn 宛先と会社と担当が無いときは埋めないでwarningsに出す() {
    let mut input = inputs(ZoomState::Read(vec![]));
    input.contacts.clear();
    input.company = None;
    input.owner_name = None;
    input.contacts_truncated = true;
    let out = assemble(&task(), &input, &defaults());
    let mail = &out[0];
    for want in [
        "担当の氏名が読めませんでした。",
        "会社名が分かりません（取引に会社が付いていないか、2 社以上あって主の会社が決まっていません）。",
        "宛先になるコンタクトのメールがありません。",
        "コンタクトが多いため、一部だけ読んでいます。",
    ] {
        assert!(mail.warnings.iter().any(|w| w == want), "{want} が無い");
    }
    let body = mail.body_text.as_deref().unwrap();
    assert!(body.contains("（会社名を確認してください）"));
    assert!(body.contains("（担当名を確認してください）"));
    assert!(mail.mail.as_ref().unwrap().to.is_empty());
    assert_eq!(field(mail, "宛先").current.as_deref(), Some("ありません"));
}

#[test]
fn コンタクトが複数あるときは宛先を確かめるよう出す() {
    let mut input = inputs(ZoomState::Read(vec![]));
    input.contacts = vec!["a@example.com".into(), "b@example.com".into()];
    let out = assemble(&task(), &input, &defaults());
    assert!(out[0]
        .warnings
        .iter()
        .any(|w| w == "コンタクトが 2 件あります。宛先を確かめてください。"));
    assert_eq!(
        out[0].mail.as_ref().unwrap().to,
        vec!["a@example.com".to_string(), "b@example.com".to_string()]
    );
}

#[test]
fn 既定の文面と設定に社内の名前やアドレスが無い() {
    let d = defaults();
    for text in [&d.subject, &d.body] {
        assert!(!text.contains('@'), "{text}");
        assert!(!text.contains("http"), "{text}");
    }
    let slots = (SLOTS.default)().to_string();
    assert!(!slots.contains('@'), "{slots}");
}

// ---------------------------------------------------------------------------
// 読み取りつきの試験（偽 HubSpot）
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 担当が読めない取引では候補日を出さない() {
    let mut hs = fake::FakeHubSpot::default();
    hs.object(
        "deals",
        "9001",
        json!({
            "dealname": "合成会社の案件",
            "contract_start_date": "2026-12-21"
        }),
    );
    hs.link("deals", "contacts", "9001", &["101"]);
    hs.link("deals", "companies", "9001", &["201"]);
    hs.object("contacts", "101", json!({"email": "customer@example.com"}));
    hs.object("companies", "201", json!({"name": "合成会社"}));
    let (hs, client) = fake::start(hs).await;

    let ctx = DraftCtx::for_test(Some(std::sync::Arc::new(client)), None);
    let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
    assert_eq!(drafts.len(), 2);
    let mail = &drafts[0];
    assert_eq!(
        mail.mail.as_ref().unwrap().to,
        vec!["customer@example.com".to_string()]
    );
    assert!(mail.warnings.iter().any(|w| w
        == "取引の担当（consultant）と担当者のメールが読めなかったため、候補日は出していません。"));
    assert!(mail
        .body_text
        .as_deref()
        .unwrap()
        .contains("（候補日をここに入れてください）"));

    let paths = hs.paths();
    assert!(paths.contains(&"/crm/v3/objects/deals/9001".to_string()));
    assert!(paths.contains(&"/crm/v3/objects/contacts/batch/read".to_string()));
    assert!(paths.contains(&"/crm/v3/objects/companies/batch/read".to_string()));
    assert!(paths
        .iter()
        .all(|p| !p.contains("patch") && !p.contains("search")));
}

#[tokio::test(flavor = "multi_thread")]
async fn 取引以外には出さない() {
    let mut t = task();
    t.object_type = super::super::super::FlowObjectType::Applicant;
    let err = DRAFTER
        .build(&t, &DraftCtx::for_test(None, None))
        .await
        .expect_err("取引以外は断る");
    assert_eq!(err.0, "この下書きは取引の「やること」にだけ出せます");
}

#[test]
fn 会社が2社以上なら主の会社だけを使う() {
    let c = |id: &str, types: &[&str]| AssociationRef {
        id: id.into(),
        labels: vec![],
        type_names: types.iter().map(|t| t.to_string()).collect(),
    };
    let plain = "deal_to_company_unlabeled";
    let id = |refs: &[AssociationRef]| main_company(refs).map(|r| r.id.clone());
    assert_eq!(id(&[]), None);
    assert_eq!(id(&[c("1", &[plain])]), Some("1".into()));
    assert_eq!(
        id(&[c("1", &[plain]), c("2", &["deal_to_company", plain])]),
        Some("2".into())
    );
    // 主の印が無ければ、どちらの名前も使わない
    assert_eq!(id(&[c("1", &[plain]), c("2", &[plain])]), None);
}
