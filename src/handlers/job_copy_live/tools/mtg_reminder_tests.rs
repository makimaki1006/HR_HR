//! MTG の前の知らせの、日付・期限・だれ・終わった手がかり・カードの決まり（架空の値だけ）。
use super::*;
use serde_json::json;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}
fn t(h: u32, m: u32) -> Option<NaiveTime> {
    NaiveTime::from_hms_opt(h, m, 0)
}

#[test]
fn 次回の予定の原文を日付と時刻にする() {
    let base = d(2026, 11, 2);
    let r = read_meeting_date("11月26日 14時ぐらいから(仮)", base).unwrap();
    assert_eq!((r.date, r.time, r.sure), (d(2026, 11, 26), t(14, 0), true));
    // 漢数字と「の」
    let r = read_meeting_date("12月の二日の十時", base).unwrap();
    assert_eq!((r.date, r.time), (d(2026, 12, 2), t(10, 0)));
    // 月が無い: その MTG の日より後の同じ月か翌月
    let r = read_meeting_date("24日（火曜日）一時", d(2026, 10, 23)).unwrap();
    assert_eq!((r.date, r.time, r.sure), (d(2026, 11, 24), t(13, 0), true));
    let r = read_meeting_date("27日の同じ時間", d(2026, 10, 28)).unwrap();
    assert_eq!((r.date, r.time), (d(2026, 11, 27), None));
    // 「11月24の火曜日」
    let r = read_meeting_date("11月24の火曜日 14時", d(2026, 10, 23)).unwrap();
    assert_eq!((r.date, r.time, r.sure), (d(2026, 11, 24), t(14, 0), true));
    // 年をまたぐ
    let r = read_meeting_date("1月8日 10時半", d(2026, 12, 18)).unwrap();
    assert_eq!((r.date, r.time), (d(2027, 1, 8), t(10, 30)));
    // 曜日が合わないときは確かでない
    let r = read_meeting_date("11月26日（月）15時", base).unwrap();
    assert!(!r.sure);
    // 来週の曜日
    let r = read_meeting_date("来週の水曜 11:00", d(2026, 12, 24)).unwrap();
    assert_eq!((r.date, r.time), (d(2026, 12, 30), t(11, 0)));
    assert_eq!(read_meeting_date("未定", base), None);
    assert_eq!(read_meeting_date("", base), None);
}

#[test]
fn 期限の原文を日付にする() {
    let base = d(2026, 11, 12); // 木曜
    assert_eq!(read_due("明日中", base), Due::Date(d(2026, 11, 13)));
    assert_eq!(read_due("この後", base), Due::Date(base));
    assert_eq!(read_due("今週中", base), Due::Date(d(2026, 11, 13)));
    assert_eq!(read_due("来週", base), Due::Date(d(2026, 11, 20)));
    assert_eq!(read_due("11月17日", base), Due::Date(d(2026, 11, 17)));
    assert_eq!(read_due("今月中", base), Due::Date(d(2026, 11, 30)));
    // 「12月末」はその月の末日。「12月中旬」は日付にしない
    assert_eq!(read_due("12月末ぐらい", base), Due::Date(d(2026, 12, 31)));
    assert_eq!(read_due("1月中", base), Due::Date(d(2027, 1, 31)));
    assert_eq!(read_due("12月中旬", base), Due::None);
    assert_eq!(read_due("次回MTGまで", base), Due::NextMtg);
    assert_eq!(read_due("", base), Due::None);
    assert_eq!(read_due("なるべく早め", base), Due::None);
    // 「以降」は始まりなので期限にしない
    assert_eq!(read_due("明日以降、顧客へ連絡する", base), Due::None);
    assert_eq!(
        read_due("18日以降に連絡し、20日までに決める", base),
        Due::Date(d(2026, 11, 20))
    );
}

#[test]
fn だれがやるかを決める() {
    let internal = Internal::new(["架空 太郎", "見本 花子"]);
    assert_eq!(who_of_owner("自社", &internal), Who::Ours);
    assert_eq!(who_of_owner("自社(架空)", &internal), Who::Ours);
    assert_eq!(who_of_owner("顧客", &internal), Who::Customer);
    assert_eq!(who_of_owner("両方", &internal), Who::Both);
    assert_eq!(who_of_owner("両社", &internal), Who::Both);
    // 社内の人の名前（姓だけも）
    assert_eq!(who_of_owner("架空太郎", &internal), Who::Ours);
    assert_eq!(who_of_owner("見本", &internal), Who::Ours);
    // 知らない名前は分からない（お客様と決めつけない）
    assert_eq!(who_of_owner("例示", &internal), Who::Unknown);
    assert_eq!(who_of_owner("", &internal), Who::Unknown);

    assert_eq!(
        who_of_sentence("顧客は写真を撮って送る", &internal),
        Who::Customer
    );
    assert_eq!(
        who_of_sentence("架空太郎は修正版をすぐ送る", &internal),
        Who::Ours
    );
    assert_eq!(
        who_of_sentence("12月17日に初回の打ち合わせを行う", &internal),
        Who::Unknown
    );
}

#[test]
fn 会議番号とパスコードはどの書き方でも伏せる() {
    let internal = Internal::new(["架空 太郎"]);
    let x = "（伏せました）";
    for (text, want) in [
        (
            "ミーティング番号（12345678901）とパスコード（1234567）を入力",
            format!("ミーティング番号（{x}）とパスコード（{x}）を入力"),
        ),
        (
            "会議の番号は123 4567 8901です",
            format!("会議の番号は{x}です"),
        ),
        (
            "ミーティング ID：１２３ ４５６７ ８９０１",
            format!("ミーティング ID：{x}"),
        ),
        ("パスコード１２３４５６", format!("パスコード{x}")),
        ("パスコードは、123456です", format!("パスコードは、{x}です")),
        ("パスコードを123456に変更", format!("パスコードを{x}に変更")),
        ("PW：1234", format!("PW：{x}")),
        ("ZoomのPW: abc123", format!("ZoomのPW: {x}")),
        ("パスワード：Abcdefgh", format!("パスワード：{x}")),
        ("パスワードはAbcdefghです", format!("パスワードは{x}です")),
        (
            "パスワードを「架空1234」に変更",
            format!("パスワードを「{x}」に変更"),
        ),
        ("パスワード（かくう・小文字）", format!("パスワード（{x}）")),
        (
            "パスワード（担当が設定したもの）で",
            "パスワード（担当が設定したもの）で".into(),
        ),
        (
            "zoom.us/j/12345678901?pwd=abc を開く",
            "（Zoom の URL） を開く".into(),
        ),
        // 日付・金額・電話番号は、値と取り違えない形だけ残す
        (
            "パスワードは12/26までに連絡",
            "パスワードは12/26までに連絡".into(),
        ),
        ("パスワード：12/26", format!("パスワード：{x}")),
        (
            "パスワードは3000円の件と一緒に",
            "パスワードは3000円の件と一緒に".into(),
        ),
        (
            "パスコード: 123456 2026年1月5日",
            format!("パスコード: {x} 2026年1月5日"),
        ),
        (
            "パスワードは090-0000-0000に電話して確かめる",
            "パスワードは090-0000-0000に電話して確かめる".into(),
        ),
        (
            "パスワードはAirWorkの画面で",
            "パスワードはAirWorkの画面で".into(),
        ),
    ] {
        assert_eq!(mask_names(text, &internal), want, "{text}");
    }
}

#[test]
fn 主語でだれかを決め_社外の人の名前は伏せる() {
    let internal = Internal::new(["架空 太郎", "見本 花子"]);
    assert_eq!(who_of_sentence("架空が資料を送る", &internal), Who::Ours);
    for (text, want) in [
        ("顧客に電話し、折り返しを待つ", Who::Ours),
        ("顧客に資料を送ってもらう", Who::Customer),
        ("顧客による確認の時期に合わせる", Who::Customer),
        ("顧客が不在の場合はメールする", Who::Unknown),
        ("顧客が不在の場合は、自社が翌日に電話する", Who::Ours),
        ("顧客は応募が来た場合に連絡する", Who::Customer),
        ("顧客にて写真を用意する", Who::Customer),
        ("写真はお客様にて用意する", Who::Customer),
    ] {
        assert_eq!(who_of_sentence(text, &internal), want, "{text}");
    }
    assert_eq!(
        mask_names(
            "ミーティングID：123 4567 8901、パスコード: a1b2C3。パスワードは17時以降に確かめる",
            &internal
        ),
        "ミーティングID：（伏せました）、パスコード: （伏せました）。パスワードは17時以降に確かめる"
    );
    assert_eq!(
        mask_names(
            "https://example.zoom.us/j/1234567890?pwd=abc を送る",
            &internal
        ),
        "（Zoom の URL） を送る"
    );
    assert_eq!(
        who_of_sentence("自社（見本）が求人票を直す", &internal),
        Who::Ours
    );
    assert_eq!(
        who_of_sentence("通話相手：明日の会に出る", &internal),
        Who::Customer
    );
    assert_eq!(
        who_of_sentence("相手が社内で共有する", &internal),
        Who::Customer
    );
    // 様・さんの付く人は、社員と同じ姓でも弊社にしない
    assert_eq!(
        who_of_sentence("架空様が書類を出す", &internal),
        Who::Unknown
    );
    // 「氏」が付いた人も、社員と同じ姓なら弊社にしない（応募者と重なることがあるため）
    assert_eq!(
        who_of_sentence("見本氏は今後の面接で聞き取る", &internal),
        Who::Unknown
    );
    assert_eq!(
        who_of_sentence("正式決定後は顧客が通知を送る", &internal),
        Who::Customer
    );
    // 「社員の姓＋から」は弊社
    assert_eq!(
        who_of_sentence("明日以降、架空から顧客へ確認の連絡をする", &internal),
        Who::Ours
    );
    assert_eq!(
        mask_names(
            "顧客は例示様から回答を得る。ケイジさん・別例さんの件。お客様と皆様と担当者様",
            &internal
        ),
        "顧客は（名前）様から回答を得る。（名前）さん・（名前）さんの件。お客様と皆様と担当者様"
    );
    assert_eq!(
        mask_names("人事室の例示氏に頼む", &internal),
        "人事室の（名前）氏に頼む"
    );
    // 社員の姓名がそのまま一致するときだけ伏せない。姓だけは伏せる
    assert_eq!(
        mask_names("見本花子さんが聞く", &internal),
        "見本花子さんが聞く"
    );
    assert_eq!(
        mask_names("見本氏が面接で聞く", &internal),
        "（名前）氏が面接で聞く"
    );
    // 「さま」「殿」、名と敬称の間の空白、姓と名の間の空白も伏せる。「応募者（…）」のかっこの中は敬称が無くても伏せる
    assert_eq!(
        mask_names(
            "例示 花子さま・別例殿・別例 次郎 さんのZoomミーティング",
            &internal
        ),
        "（名前）さま・（名前）殿・（名前）さんのZoomミーティング"
    );
    assert_eq!(
        mask_names(
            "【応募者（例示 花子さま）の書類ご提出】応募者（26歳）",
            &internal
        ),
        "【応募者（名前）の書類ご提出】応募者（26歳）"
    );
    // 名前ではないもの
    assert_eq!(
        mask_names("ご苦労さま・お疲れさま・同様・仕様・氏名・様式", &internal),
        "ご苦労さま・お疲れさま・同様・仕様・氏名・様式"
    );
    // 応募者の話をしている文では、敬称の無い姓名も伏せる（社員と同じ姓でも、社員の姓名でなければ伏せる）
    assert_eq!(
        mask_names(
            "応募者の進捗と面接基準を確かめ、見本次郎の寮・労働条件を検討した。",
            &internal
        ),
        "応募者の進捗と面接基準を確かめ、（名前）の寮・労働条件を検討した。"
    );
    assert_eq!(
        mask_names("応募者の山田花子の面接日を決める", &internal),
        "応募者の（名前）の面接日を決める"
    );
    assert_eq!(
        mask_names("候補者：架空花子は辞退した。候補者：未定", &internal),
        "候補者：（名前）は辞退した。候補者：未定"
    );
    assert_eq!(
        mask_names("応募者（例示花子・28歳）と応募者（3名）", &internal),
        "応募者（名前・28歳）と応募者（3名）"
    );
    // カタカナの姓名は、空白・「・」でつながる姓も伏せる
    assert_eq!(
        mask_names("カクウ ハナコ様とカクウ・ハナコ様", &internal),
        "（名前）様と（名前）様"
    );
    // 消しすぎない: 社員の姓名・姓だけの人・役職・地名・言葉はそのまま。応募の話でない文は姓名も伏せない
    assert_eq!(
        mask_names(
            "面接は見本花子が同席し、例示が案内する。面接は中村区の事務所で、伊藤部長が出る。応募の原因と原則を見る。山田工業と久保田から応募の件で連絡があり、山田本人へ面接の理由を聞く。中村在住の候補者。見本花子が山田花子の件を共有した",
            &internal
        ),
        "面接は見本花子が同席し、例示が案内する。面接は中村区の事務所で、伊藤部長が出る。応募の原因と原則を見る。山田工業と久保田から応募の件で連絡があり、山田本人へ面接の理由を聞く。中村在住の候補者。見本花子が山田花子の件を共有した"
    );
    // 弊社とお客様の両方がする文は両方。お客様がされる側にだけ出る文は弊社
    assert_eq!(
        who_of_sentence("顧客は内容を出し、自社は作成して送る", &internal),
        Who::Both
    );
    assert_eq!(
        who_of_sentence("見本花子は案内を送り、顧客は日時をすぐ確かめる", &internal),
        Who::Both
    );
    assert_eq!(
        who_of_sentence("少ない場合は、顧客と面接の案を後日相談する", &internal),
        Who::Ours
    );
    // 商品名の「電話ワーク」は電話の約束ではない
    assert!(!CALL_WORDS.is_match("電話ワークの見積りをメールで送る"));
    assert!(CALL_WORDS.is_match("この後電話して確かめる"));
    assert!(is_event("25日10時に打ち合わせを行う"));
    assert!(!is_event("打ち合わせの案内をメールで送る"));
}

fn mtg_event(date: &str, promises: Value, decided: Value) -> Value {
    json!({"kind":"mtg","date":date,"uuid":"abc/def==","promises":promises,"decided":decided})
}

#[test]
fn 議事の約束を並べ_記録があるものだけ記録ありにする() {
    let today = d(2026, 11, 14);
    let internal = Internal::new(["架空 太郎"]);
    let events = vec![
        json!({"kind":"email","date":"2026-11-13","direction":"送った","mail_type":"MTG実施","subject":"架空の御礼","mail_id":"9001"}),
        json!({"kind":"email","date":"2026-11-13","direction":"送った","mail_type":"応募の報告","subject":"（出さない）","mail_id":"9002"}),
        mtg_event(
            "2026-11-12",
            json!([
                {"task":"求人票を明日中に展開・公開する","owner":"自社","due":"明日中"},
                {"task":"送付された求人刷新版を確認する","owner":"顧客","due":"11月13日"},
                {"task":"採用人数が見えたら共有する","owner":"顧客","due":""},
            ]),
            json!([{"point":"求人票を明日展開・公開","quote":"明日中には展開かけれれば","side":"自社"}]),
        ),
    ];
    let listing = vec![(d(2026, 11, 13), "架空の求人".to_string(), vec!["本文"])];
    let deal = DealIn {
        id: "1".into(),
        name: "架空の取引".into(),
        company: "架空の会社".into(),
        ..Default::default()
    };
    let c = card(&deal, vec![], &events, Some(&listing), &internal, today);
    assert_eq!(c.minutes_date.as_deref(), Some("2026-11-12"));
    assert_eq!(c.items.len(), 3);
    let a = &c.items[0];
    assert_eq!(a.who, Who::Ours);
    assert_eq!(a.due.as_deref(), Some("2026-11-13"));
    assert_eq!(a.state, ItemState::Recorded);
    assert_eq!(
        a.evidence.as_deref(),
        Some("11/13 に求人「架空の求人」の本文が変わった記録があります")
    );
    assert_eq!(a.quote.as_deref(), Some("明日中には展開かけれれば"));
    assert!(a
        .link
        .as_deref()
        .unwrap()
        .contains("meeting_id=abc%2Fdef%3D%3D"));
    // お客様の約束: 求人の変更では「済み」にしない。期限を過ぎていて記録も無いので期限切れ
    let b = &c.items[1];
    assert_eq!(b.who, Who::Customer);
    assert_eq!(b.state, ItemState::Check);
    assert!(b.overdue);
    assert_eq!(b.quote, None);
    // 期限の無い約束は期限切れにしない
    assert!(!c.items[2].overdue);
    // 応募の報告のメールは件名を出さず、数だけ
    assert_eq!(c.mails.len(), 1);
    assert_eq!(c.applicant_mails, 1);
}

#[test]
fn 議事が無いときは電話の要約から拾い_議事が無いと書く() {
    let today = d(2026, 12, 20);
    let internal = Internal::new(["架空 太郎"]);
    let events = vec![
        json!({"kind":"call","date":"2026-12-18","call_id":"5001","direction":"outbound","duration_sec":120.0,
            "summary":{"summary":"架空の要約","next_action":"顧客は写真を撮って送る。架空太郎は修正版を明日送る。"}}),
        // 要約の無い 60 秒以上の電話は、本数とリンクを出す（60 秒未満は出さない）
        json!({"kind":"call","date":"2026-12-17","call_id":"5003","direction":"outbound","duration_sec":480.0,"summary":null}),
        json!({"kind":"call","date":"2026-12-17","call_id":"5004","direction":"outbound","duration_sec":40.0,"summary":null}),
        json!({"kind":"zoom_mtg","date":"2026-12-10"}),
        // 120 日より前の議事は使わない
        mtg_event(
            "2026-07-01",
            json!([{"task":"古い約束","owner":"自社","due":""}]),
            json!([]),
        ),
    ];
    let deal = DealIn {
        id: "2".into(),
        ..Default::default()
    };
    let c = card(&deal, vec![], &events, Some(&[]), &internal, today);
    assert_eq!(c.minutes_date, None);
    assert!(
        c.minutes_note.contains("議事がありません"),
        "{}",
        c.minutes_note
    );
    assert_eq!(c.last_mtg.as_deref(), Some("2026-12-10"));
    assert_eq!(c.items.len(), 2);
    assert!(c.items.iter().all(|i| i.from == ItemFrom::Call));
    assert_eq!(c.items[0].who, Who::Customer);
    assert_eq!(c.items[1].who, Who::Ours);
    assert_eq!(c.items[1].due.as_deref(), Some("2026-12-19"));
    assert_eq!(c.items[1].basis.as_deref(), Some("架空の要約"));
    assert!(c.items.iter().all(|i| !i.old));
    assert_eq!(c.unsummarized_count, 1);
    assert_eq!(c.unsummarized_calls[0].secs, 480);
    assert!(c.unsummarized_calls[0]
        .link
        .as_deref()
        .unwrap()
        .ends_with("/record/0-48/5003"));
    assert!(c.items[1]
        .link
        .as_deref()
        .unwrap()
        .ends_with("/record/0-48/5001"));
    // 最後の MTG より前の電話は拾わない
    let events = vec![
        json!({"kind":"call","date":"2026-12-05","call_id":"5002","direction":"outbound",
            "summary":{"summary":"","next_action":"架空太郎が資料を送る。"}}),
        json!({"kind":"mtg","date":"2026-12-10","promises":[],"decided":[]}),
    ];
    let c = card(&deal, vec![], &events, Some(&[]), &internal, today);
    assert!(c.items.is_empty());
}

#[test]
fn 議事の後に別の_mtg_があれば古いかもしれないと書く() {
    let today = d(2026, 12, 20);
    let internal = Internal::new(["架空 太郎"]);
    let events = vec![
        json!({"kind":"mtg","date":"2026-12-03","promises":[],"decided":[]}),
        mtg_event(
            "2026-11-10",
            json!([{"task":"資料を送る","owner":"自社","due":"今週中"}]),
            json!([]),
        ),
        // 打ち合わせの案内のメールは、資料を送る約束の手がかりにしない
        json!({"kind":"email","date":"2026-11-11","direction":"送った","mail_type":"MTG予定","subject":"架空の案内","mail_id":"1"}),
        json!({"kind":"email","date":"2026-11-12","direction":"送った","mail_type":"MTG実施","subject":"架空の御礼","mail_id":"2"}),
    ];
    let deal = DealIn {
        id: "3".into(),
        ..Default::default()
    };
    let c = card(&deal, vec![], &events, Some(&[]), &internal, today);
    assert_eq!(c.items.len(), 1);
    assert!(c.items[0].stale.as_deref().unwrap().contains("12/3"));
    // 古い宿題を畳んでも見えるよう、カードの上の行にも議事の無い MTG を書く
    assert_eq!(
        c.minutes_note,
        "その後の MTG（12/3）は議事がありません。そこで決まったことは出ていません。"
    );
    // 2 週間より前に決まったものは古い宿題
    assert!(c.items[0].old);
    // 送ったメールは手がかり（済みにはしない）
    assert_eq!(c.items[0].state, ItemState::Recorded);
    assert!(
        c.items[0]
            .evidence
            .as_deref()
            .unwrap()
            .contains("11/12 に送ったメール"),
        "{:?}",
        c.items[0].evidence
    );
}

#[test]
fn 議事の後に_mtg_が2回以上あれば古い約束を並べない() {
    let today = d(2026, 12, 20);
    let internal = Internal::new(["架空 太郎"]);
    let events = vec![
        json!({"kind":"mtg","date":"2026-12-03","promises":[],"decided":[]}),
        json!({"kind":"zoom_mtg","date":"2026-11-20"}),
        mtg_event(
            "2026-11-01",
            json!([{"task":"資料を送る","owner":"自社","due":""}]),
            json!([]),
        ),
    ];
    let deal = DealIn {
        id: "4".into(),
        ..Default::default()
    };
    let c = card(&deal, vec![], &events, Some(&[]), &internal, today);
    assert!(c.items.is_empty());
    assert_eq!(c.minutes_date, None);
    assert!(
        c.minutes_note.contains("11/1") && c.minutes_note.contains("2 回"),
        "{}",
        c.minutes_note
    );
}

#[test]
fn 予定を出どころごとに合わせて数える() {
    let today = d(2026, 12, 24);
    let to = d(2026, 12, 31);
    let scope: HashSet<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
    let mut plans = Plans::new();
    // a: 議事の次回予定（12/26）とメールの推定（12/26）が重なる → 1 件、出どころ 2 つ
    plan_from_minutes(
        &mut plans,
        &[
            ("a".into(), d(2026, 11, 26), "12月26日 15時".into()),
            // 古い議事は使わない（新しい方だけ）
            ("a".into(), d(2026, 10, 1), "12月27日".into()),
            // b: 先の予定だけ
            ("b".into(), d(2026, 12, 1), "1月15日".into()),
            // 範囲外の取引
            ("z".into(), d(2026, 12, 1), "12月25日".into()),
        ],
        &scope,
        today,
    );
    plan_from_mail(
        &mut plans,
        &[("a".into(), d(2026, 12, 26), "高".into())],
        &scope,
        today,
    );
    let deals: Vec<DealIn> = ["a", "b", "c", "d"]
        .iter()
        .map(|id| DealIn {
            id: id.to_string(),
            action_date: (*id == "c").then(|| d(2026, 12, 28)),
            ..Default::default()
        })
        .collect();
    let (counts, near, unknown, later) = split_plans(&plans, &deals, today, to);
    assert_eq!(counts.deals, 4);
    assert_eq!(counts.with_meeting, 1);
    assert_eq!(counts.later_only, 1);
    assert_eq!(counts.unknown, 2);
    assert_eq!(counts.unknown_with_action, 1);
    assert_eq!(
        (counts.from_minutes, counts.from_mail, counts.from_zoom),
        (1, 1, 0)
    );
    let a = &near["a"];
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].date, "2026-12-26");
    assert_eq!(a[0].time.as_deref(), Some("15:00"));
    assert_eq!(
        a[0].sources.iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![SourceKind::Minutes, SourceKind::Mail]
    );
    assert_eq!(later[0].next_mtg.as_deref(), Some("2027-01-15"));
    assert_eq!(
        unknown
            .iter()
            .map(|u| u.deal_id.as_str())
            .collect::<Vec<_>>(),
        vec!["c", "d"]
    );
}

#[test]
fn zoom_の予定を会議番号と件名の会社名で取引に当てる() {
    let deals = vec![
        LDeal::new(
            "10".into(),
            "架空工業株式会社".into(),
            "2026-10-01".into(),
            "2027-03-31".into(),
            "7".into(),
        ),
        LDeal::new(
            "11".into(),
            "見本商事株式会社".into(),
            "2026-10-01".into(),
            "2027-03-31".into(),
            "7".into(),
        ),
    ];
    let mut resolver = Resolver::new(deals, HashMap::new());
    resolver.push_history("81234567890", "", "2026-12-01 10:00", "u1", "11");
    let scope: HashSet<String> = ["10", "11"].iter().map(|s| s.to_string()).collect();
    let start = |day: u32| {
        DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T01:00:00Z"))
            .unwrap()
            .with_timezone(&Utc)
    };
    let zoom = vec![
        // 件名の会社名で当たる
        ZoomPlan {
            meeting_id: "89999999999".into(),
            topic: "【定期MTG】架空工業株式会社御中".into(),
            start: start(25),
            host_name: "架空 太郎".into(),
            host_owner_id: "7".into(),
            ..Default::default()
        },
        // 件名に会社名が無くても、過去の同じ会議番号で当たる
        ZoomPlan {
            meeting_id: "81234567890".into(),
            topic: "定例".into(),
            start: start(26),
            host_name: "架空 太郎".into(),
            host_owner_id: "7".into(),
            ..Default::default()
        },
        // どちらでも当たらない
        ZoomPlan {
            meeting_id: "80000000000".into(),
            topic: "社内の打ち合わせ".into(),
            start: start(27),
            host_name: "架空 太郎".into(),
            ..Default::default()
        },
        // 面接は当てず、件名も返さない（数だけ）
        ZoomPlan {
            meeting_id: "80000000001".into(),
            topic: "【面接】架空 応募者様（架空工業株式会社）".into(),
            start: start(28),
            host_name: "架空 太郎".into(),
            ..Default::default()
        },
    ];
    let mut plans = Plans::new();
    let (unlinked, interviews) = link_zoom(&mut plans, &zoom, &resolver, &scope);
    assert_eq!(interviews, 1);
    assert_eq!(
        plans["10"].keys().copied().collect::<Vec<_>>(),
        vec![d(2026, 12, 25)]
    );
    assert_eq!(
        plans["11"].keys().copied().collect::<Vec<_>>(),
        vec![d(2026, 12, 26)]
    );
    let (time, src) = &plans["10"][&d(2026, 12, 25)];
    assert_eq!(*time, t(10, 0));
    assert_eq!(src[0].kind, SourceKind::Zoom);
    assert_eq!(unlinked.len(), 1);
    assert_eq!(unlinked[0].0.topic, "社内の打ち合わせ");
}

#[test]
fn 事業所の書き方が違っても_同じ担当の契約中の取引に会社名の頭で当てる() {
    let deals = vec![
        LDeal::new(
            "20".into(),
            "再契約＿サブスク継続②＿架空工業株式会社　工事部".into(),
            "2026-08-28".into(),
            "2027-02-27".into(),
            "7".into(),
        ),
        LDeal::new(
            "21".into(),
            "見本フーズ株式会社　岡山本部".into(),
            "2026-07-31".into(),
            "2027-01-30".into(),
            "7".into(),
        ),
        LDeal::new(
            "22".into(),
            "見本フーズ株式会社　名古屋統轄本部".into(),
            "2026-06-22".into(),
            "2027-06-21".into(),
            "7".into(),
        ),
        // 担当が違う取引にも当てるが、そう書く
        LDeal::new(
            "23".into(),
            "例示運輸株式会社　物流部".into(),
            "2026-08-01".into(),
            "2027-01-31".into(),
            "8".into(),
        ),
        // 契約期間の外の取引には当てない
        LDeal::new(
            "24".into(),
            "別例商事株式会社　本社".into(),
            "2025-01-01".into(),
            "2025-06-30".into(),
            "7".into(),
        ),
    ];
    let resolver = Resolver::new(deals, HashMap::new());
    let scope: HashSet<String> = ["20", "21", "22", "23", "24"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let at = DateTime::parse_from_rfc3339("2026-12-25T04:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let plan = |topic: &str| ZoomPlan {
        meeting_id: "89000000000".into(),
        topic: topic.into(),
        start: at,
        host_name: "架空 太郎".into(),
        host_owner_id: "7".into(),
        ..Default::default()
    };
    let zoom = vec![
        plan("【定期MTG④】架空工業株式会社御中"),
        // 「統括」と「統轄」の書き違いでも、頭がいちばん長く一致する事業所に当てる
        plan("【定期MTG】見本フーズ株式会社　名古屋統括本部御中"),
        plan("【定期MTG】例示運輸株式会社御中"),
        plan("【定期MTG】別例商事株式会社御中"),
    ];
    let mut plans = Plans::new();
    let (unlinked, _) = link_zoom(&mut plans, &zoom, &resolver, &scope);
    assert!(plans.contains_key("20"));
    assert!(plans.contains_key("22"));
    assert!(!plans.contains_key("21"));
    assert!(plans["23"][&d(2026, 12, 25)].1[0]
        .how
        .contains("担当と違います"));
    assert_eq!(unlinked.len(), 1, "契約期間の外の取引には当てない");
    assert!(plans["20"][&d(2026, 12, 25)].1[0]
        .how
        .contains("担当も同じ"));
}

/// 手元で、本物のデータの写し（読むだけで取ったもの。リポジトリの外に置く）を同じ組み立てに通す。
/// `MTG_REMINDER_REAL_DIR` に sheets.json・hubspot.json・zoom_upcoming.json（任意で listing.json）を置き、
/// `answer.json` を書き出す。CI では動かない。
#[test]
#[ignore = "手元の確かめ用。本物のデータの写しが要る"]
fn 本物のデータの写しを組み立てに通す() {
    use crate::handlers::call_quality::sheets::SheetData;
    use std::sync::Arc;
    let dir = std::path::PathBuf::from(
        std::env::var("MTG_REMINDER_REAL_DIR").expect("MTG_REMINDER_REAL_DIR"),
    );
    let read = |name: &str| -> Value {
        serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap_or_else(|_| b"null".to_vec()))
            .unwrap()
    };
    let tabs = read("sheets.json");
    let sheet = |name: &str| -> Arc<SheetData> {
        let t = &tabs[name];
        Arc::new(SheetData {
            header: t["header"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|h| h.as_str().unwrap_or("").to_string())
                .collect(),
            rows: t["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| {
                    r.as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| Arc::from(c.as_str().unwrap_or("")))
                        .collect()
                })
                .collect(),
            fetched_at: std::time::Instant::now(),
        })
    };
    let sheets = cs::Sheets {
        pending_recordings: None,
        deal: sheet("CS_取引"),
        call: sheet("CS_通話明細"),
        mtg: sheet("CS_MTG"),
        history: sheet("CS_プロパティ履歴"),
        customer: sheet("CS_顧客"),
        mail_mtg: sheet("CS_MTG実施日_メール由来"),
        mail_history: sheet("CS_メール履歴"),
        zoom_mtg: sheet("CS_MTG実施日_Zoom由来"),
        zoom_stale: false,
        handover: sheet("CS_担当交代"),
        owner_hist: sheet("CS_担当履歴"),
        meta: sheet("CS_メタ"),
        all_cached: true,
    };
    let summary = Some(sheet("CS_通話要約"));
    let hs = read("hubspot.json");
    let owners: Vec<(String, String, String)> = hs["owners"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| {
            (
                s(o, "id").to_string(),
                s(o, "name").to_string(),
                s(o, "email").to_lowercase(),
            )
        })
        .collect();
    let name_of = |id: &str| {
        owners
            .iter()
            .find(|o| o.0 == id)
            .map_or("（担当なし）".to_string(), |o| o.1.clone())
    };
    let today = std::env::var("MTG_REMINDER_TODAY")
        .ok()
        .and_then(|t| NaiveDate::parse_from_str(&t, "%Y-%m-%d").ok())
        .unwrap_or_else(super::super::today);
    let mut deals = Vec::new();
    let mut all_deals = Vec::new();
    for d in hs["deals"].as_array().into_iter().flatten() {
        let p = &d["properties"];
        let v = |k: &str| s(p, k).to_string();
        let pipeline = v("pipeline");
        if !listings::is_delivery(Some(&pipeline)) {
            continue;
        }
        all_deals.push(LDeal::new(
            s(d, "id").to_string(),
            v("dealname"),
            v("contract_start_date"),
            v("contract_expiration_date"),
            v("consultant"),
        ));
        if active_deal(Some(&pipeline), &v("dealname"), &v("dealstage")) {
            deals.push(DealIn {
                id: s(d, "id").to_string(),
                name: v("dealname"),
                company: if s(d, "company").is_empty() {
                    v("dealname")
                } else {
                    s(d, "company").to_string()
                },
                owner_name: name_of(&v("consultant")),
                owner_id: v("consultant"),
                action_date: owner_todo::date(&v("actionyotei")),
            });
        }
    }
    let zoom_raw = read("zoom_upcoming.json");
    let now = DateTime::parse_from_rfc3339(&format!("{today}T00:00:00+09:00"))
        .unwrap()
        .with_timezone(&Utc);
    let mut zoom = Vec::new();
    for (email, v) in zoom_raw.as_object().into_iter().flatten() {
        let owner = owners.iter().find(|o| o.2 == email.to_lowercase());
        // 見ている取引の担当の分だけ（本番と同じ）
        let Some(owner) = owner.filter(|o| deals.iter().any(|d| d.owner_id == o.0)) else {
            continue;
        };
        zoom.extend(zoom_plans_from(v, &owner.1, &owner.0, now));
    }
    zoom.sort_by(|a, b| a.start.cmp(&b.start).then(a.meeting_id.cmp(&b.meeting_id)));
    let listing = read("listing.json").as_object().map(|m| {
        m.iter()
            .map(|(deal, rows)| {
                let rows = rows
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| {
                        let fields: Vec<&'static str> = r[2]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|f| {
                                ["本文", "給与", "求人名"]
                                    .into_iter()
                                    .find(|x| Some(*x) == f.as_str())
                            })
                            .collect();
                        Some((
                            NaiveDate::parse_from_str(r[0].as_str()?, "%Y-%m-%d").ok()?,
                            r[1].as_str()?.to_string(),
                            fields,
                        ))
                    })
                    .collect();
                (deal.clone(), rows)
            })
            .collect()
    });
    let days = std::env::var("MTG_REMINDER_DAYS")
        .ok()
        .and_then(|d| d.parse().ok())
        .unwrap_or(DEFAULT_DAYS);
    let started = std::time::Instant::now();
    let answer = assemble(Loaded {
        today,
        days,
        owner_label: "全員".into(),
        owner: "all".into(),
        staff: owners
            .iter()
            .filter(|o| deals.iter().any(|d| d.owner_id == o.0))
            .map(|o| o.1.clone())
            .collect(),
        deals,
        all_deals,
        sheets,
        summary,
        zoom: Some((zoom, vec![])),
        listing,
        notes: vec![],
    });
    eprintln!(
        "組み立て {} ms、カード {} 件",
        started.elapsed().as_millis(),
        answer.cards.len()
    );
    if std::env::var("MTG_REMINDER_DEBUG").is_ok() {
        use crate::consulting_sync::mail::names::{company, topic_company};
        for z in &answer.unlinked_zoom {
            let (tc, office) = topic_company(&z.topic);
            let head: String = tc.chars().take(3).collect();
            let keys: Vec<String> = hs["deals"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|d| s(&d["properties"], "dealname").to_string())
                .filter(|n| !head.is_empty() && n.contains(&head))
                .map(|n| format!("{n} => {:?}", company(&n)))
                .take(4)
                .collect();
            eprintln!("DEBUG {} => ({tc}, {office}) | {:?}", z.topic, keys);
        }
    }
    std::fs::write(
        dir.join("answer.json"),
        serde_json::to_vec_pretty(&answer).unwrap(),
    )
    .unwrap();
}

#[test]
fn 担当と管理者でない人にはメールの件名を外す() {
    let today = d(2026, 12, 20);
    let internal = Internal::new(["架空 太郎"]);
    let events = vec![
        mtg_event(
            "2026-12-10",
            json!([{"task":"資料を送る","owner":"自社","due":"今週中"}]),
            json!([]),
        ),
        json!({"kind":"email","date":"2026-12-11","direction":"送った","mail_type":"MTG実施","subject":"架空の御礼と資料","mail_id":"7"}),
    ];
    let deal = DealIn {
        id: "9".into(),
        ..Default::default()
    };
    let mut c = card(&deal, vec![], &events, Some(&[]), &internal, today);
    assert!(c.mails[0].subject.contains("架空の御礼"));
    assert!(c.items[0]
        .evidence
        .as_deref()
        .unwrap()
        .contains("架空の御礼"));
    hide_mail_subjects(&mut c);
    assert!(c.mails[0].subject.is_empty() && c.mails[0].subject_hidden);
    assert_eq!(
        c.items[0].evidence.as_deref(),
        Some("12/11 に送ったメールがあります（MTG実施。件名は担当と管理者だけに出します）")
    );
}

/// 要約のある電話を上限まで拾った後も、要約の無い電話は数え続ける。
#[test]
fn 要約のある電話を拾い終えた後も要約の無い電話を数える() {
    let today = d(2026, 12, 20);
    let internal = Internal::new(["架空 太郎"]);
    // 要約のある電話 6 本（新しい順）。
    let mut events: Vec<_> = (0..6)
        .map(|n| {
            json!({"kind":"call","date":format!("2026-12-{:02}", 18 - n),"call_id":format!("50{n:02}"),
                "direction":"outbound","duration_sec":120.0,
                "summary":{"summary":"架空の要約","next_action":"架空太郎が資料を送る。"}})
        })
        .collect();
    // その前の日に、要約の無い電話 1 本。
    events.push(
        json!({"kind":"call","date":"2026-12-12","call_id":"5099","direction":"outbound",
        "duration_sec":480.0,"summary":null}),
    );
    let deal = DealIn {
        id: "9".into(),
        ..Default::default()
    };
    let c = card(&deal, vec![], &events, Some(&[]), &internal, today);
    assert_eq!(c.unsummarized_count, 1);
    assert_eq!(c.unsummarized_calls.len(), 1);
    // 拾う文は上限までの本数（6 本目は拾わない）。
    assert_eq!(
        c.items.iter().filter(|i| i.from == ItemFrom::Call).count(),
        MAX_CALLS
    );
}
