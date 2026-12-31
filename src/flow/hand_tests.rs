//! 人の印から作る行の試験 (値はすべて架空)。周回を通した動きは `chain_tests` で見る。

use super::*;

const DEAL: &str = "1002";

fn a_yomi(day: &str) -> FlowRecord {
    FlowRecord {
        id: DEAL.into(),
        title: "架空商事".into(),
        pipeline: SHODAN.into(),
        stage: records::A_YOMI.into(),
        props: [
            (format!("{PREFIX}{ORDER_RETURNED}"), day.to_string()),
            ("order_signed_at".to_string(), day.to_string()),
        ]
        .into(),
        ..Default::default()
    }
}

fn read(at: &str, suffix: &str) -> FlowRecord {
    FlowRecord {
        id: DEAL.into(),
        title: "架空商事（申込書の締結）".into(),
        key_suffix: suffix.into(),
        props: [
            ("order_signed_at".to_string(), at.to_string()),
            (UNSURE.to_string(), "yes".to_string()),
        ]
        .into(),
        ..Default::default()
    }
}

fn key(at: &str, suffix: &str) -> String {
    let at = crate::flow::detect::parse_hubspot_time(at).unwrap();
    format!("J13:{DEAL}:{}{suffix}", at.timestamp())
}

/// 読めた方を正にして 1 行。もう確かめた書類は、読めるようになった・範囲から外れただけで確かめ直しにしない
#[test]
fn 人が入れた日とcloudsignの両方があっても1行で_確かめた分は出し直さない() {
    let hand = "2027-05-06";
    let (same, later) = ("2027-05-06T11:00:00+09:00", "2027-05-10T11:00:00+09:00");
    let doc = ":doc:abc";
    // (CloudSign で読めた時刻, 済みの行, 行の始まりと末尾)
    let cases: [(Option<&str>, Option<String>, (&str, &str)); 6] = [
        (None, None, (hand, BY_HAND)),
        (Some(same), None, (same, doc)),
        (
            Some(same),
            Some(key(hand, BY_HAND)),
            ("2027-05-06T00:00:00+09:00", BY_HAND),
        ),
        (None, Some(key(same, doc)), (same, doc)),
        // 返った日より後に締結された申込書は、別の書類なので確かめ直す
        (Some(later), Some(key(hand, BY_HAND)), (later, doc)),
        // 前の契約で確かめた分は使わない
        (
            None,
            Some(key("2026-10-01T09:00:00+09:00", doc)),
            (hand, BY_HAND),
        ),
    ];
    for (signed, done, want) in cases {
        let fed: Vec<_> = signed.into_iter().map(|at| read(at, doc)).collect();
        let at = parse_hubspot_time("2027-05-10T12:00:00+09:00").unwrap();
        let done: HashMap<_, _> = done.into_iter().map(|k| (k, at)).collect();
        let got = merge_returned("J13", &fed, vec![a_yomi(hand)], &done);
        assert_eq!(got.len(), 1, "{signed:?} {done:?}");
        let r = &got[0];
        assert_eq!(
            (r.prop("order_signed_at").unwrap(), r.key_suffix.as_str()),
            want,
            "{signed:?} {done:?}"
        );
        // 人が「返った」と言っているので、返事を待つ行は消す
        assert_eq!(r.prop(UNSURE), None);
    }
    // 印の無い取引は、読めたまま
    let fed = [read(same, doc)];
    assert_eq!(merge_returned("J13", &fed, vec![], &HashMap::new()), fed);
}

fn mark(deal: &str, value: &str) -> FlowRecordValue {
    FlowRecordValue {
        deal_id: deal.into(),
        kind: PAYMENT_CHECK.into(),
        sub_id: String::new(),
        value: value.into(),
        by: "acct@example.com".into(),
        at: "2027-07-01T00:00:00Z".into(),
    }
}

/// シートがあればシートの行が正。印と違う請求は、題に両方を書く (D185)
#[test]
fn シートと印が食い違う請求は両方を題に書く() {
    let day = |s: &str| s.parse::<NaiveDate>().unwrap();
    let row = |id: &str| {
        overdue_rows(
            id,
            "架空商事",
            day("2027-06-30"),
            day("2027-07-01"),
            Some("201"),
        )
    };
    let own = [mark("1", PAID), mark("2", NOT_PAID), mark("3", NOT_PAID)];
    assert_eq!(not_paid(&own), ["2", "3"]);
    let hand = [row("2"), row("3")].concat();
    // シートが無ければ、印の分だけ
    assert_eq!(merge_unpaid(None, &own, &hand), hand);
    // シートでは 1 と 2 が未入金
    let sheet = [row("1"), row("2")].concat();
    let got = merge_unpaid(Some(&sheet), &own, &hand);
    let ids: Vec<_> = got
        .iter()
        .map(|r| (r.id.as_str(), r.key_suffix.as_str()))
        .collect();
    let both = |id| [(id, TO_OPS), (id, TO_CS)];
    assert_eq!(ids, [both("1"), both("2"), both("3")].concat());
    for r in &got {
        assert_eq!(r.title.contains("食い違い"), r.id != "2", "{}", r.title);
        assert!(r.title.contains("期日は仮です") && !r.title.contains('円'));
    }
}
