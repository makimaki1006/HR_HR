//! overdue_task（6-5 J16e）の試験。値はすべて架空。

use super::*;

fn task(to: &str) -> FlowTask {
    let mut t = crate::flow::drafts_tests::task("900");
    t.junction = "J16e".into();
    t.key = format!("J16e:900:2026-12-01:to:{to}");
    t.title = "架空取引900".into();
    t
}

fn notice(action: OverdueAction, reminder: Option<&str>) -> OverdueNotice {
    OverdueNotice {
        deal_id: "900".into(),
        company: "株式会社ハナミチ".into(),
        invoice_no: Some("A-1001".into()),
        billing_month: "2026-10".into(),
        amount: 70_000,
        paid: 0,
        remaining: 70_000,
        due_on: "2026-11-30".parse().unwrap(),
        effective_due_on: "2026-11-30".parse().unwrap(),
        overdue_business_days: 10,
        action,
        reminder_text: reminder.map(str::to_string),
        hold_reasons: if action == OverdueAction::CheckDeposits {
            vec!["名義と照らす材料がありません".into()]
        } else {
            vec![]
        },
        warnings: vec![],
    }
}

fn text(d: &[FlowDraft]) -> String {
    format!("{d:?}")
}

#[test]
fn 行の向き先はkeyの末尾で分ける() {
    assert_eq!(to_of("J16e:900:x:to:ops"), Some(To::Ops));
    assert_eq!(to_of("J16e:900:x:to:cs"), Some(To::Cs));
    assert_eq!(to_of("J16e:900:x"), None);
}

#[test]
fn 業務管理部の行は条件がそろうときだけ催促の案と額を出す() {
    let ok = Ok(Some(notice(
        OverdueAction::Reminder,
        Some("株式会社ハナミチ 御中\n70,000 円の件"),
    )));
    let d = assemble(&task("ops"), To::Ops, &ok);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].id, "remind");
    assert_eq!(d[0].kind, FlowDraftKind::Mail);
    assert_eq!(d[0].title, "催促の案: 株式会社ハナミチ（残り 70,000 円）");
    assert!(d[0]
        .fields
        .iter()
        .any(|f| f.label == "未入金" && f.current.as_deref() == Some("70,000 円")));
    assert!(d[0]
        .fields
        .iter()
        .any(|f| f.label == "期日" && f.current.as_deref() == Some("2026-11-30（10 営業日過ぎ）")));
    // 送らない
    assert!(d[0].would_send.is_empty() && d[0].switch.is_none());
    assert_eq!(d[0].audience, FlowAudience::Owner);

    // D68・D93 の条件がそろわないときは「入金を確かめる」と理由
    let hold = Ok(Some(notice(OverdueAction::CheckDeposits, None)));
    let d = assemble(&task("ops"), To::Ops, &hold);
    assert_eq!(
        (d[0].id.as_str(), d[0].title.as_str()),
        ("check", "入金を確かめる")
    );
    let body = d[0].body_text.as_deref().unwrap();
    assert!(
        body.contains("催促の案は出していません") && body.contains("名義と照らす材料がありません"),
        "{body}"
    );

    // 見つからない・読めないときも「入金を確かめる」(無いとは言わない)
    let d = assemble(&task("ops"), To::Ops, &Ok(None));
    assert!(d[0]
        .body_text
        .as_deref()
        .unwrap()
        .contains("見つかりません"));
    let d = assemble(
        &task("ops"),
        To::Ops,
        &Err("経理のシートを読む鍵がありません".into()),
    );
    assert_eq!(d[0].warnings, ["経理のシートを読む鍵がありません"]);
    assert!(d[0]
        .body_text
        .as_deref()
        .unwrap()
        .contains("入金が無いとは言い切れません"));
}

#[test]
fn csの行は額も催促の文も出さず_知らせと気をつけることだけ() {
    for found in [
        Ok(Some(notice(
            OverdueAction::Reminder,
            Some("株式会社ハナミチ 御中\n70,000 円の件"),
        ))),
        Ok(Some(notice(OverdueAction::CheckDeposits, None))),
        Ok(None),
        Err("読めません".to_string()),
    ] {
        let d = assemble(&task("cs"), To::Cs, &found);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].id, "notice");
        let all = text(&d);
        assert!(
            !all.contains("70,000") && !all.contains("70000") && !all.contains("円"),
            "{all}"
        );
        assert!(!all.contains("御中"), "催促の文が入っている: {all}");
        let body = d[0].body_text.as_deref().unwrap();
        assert!(body.contains("次の連絡で気をつけること"), "{body}");
        assert!(
            body.contains("催促や、金額の話はしないでください"),
            "{body}"
        );
        assert!(d[0].fields.is_empty() && d[0].mail.is_none());
    }
    // 条件がそろわないときは、まだ未入金とは決まっていないと書く
    let d = assemble(
        &task("cs"),
        To::Cs,
        &Ok(Some(notice(OverdueAction::CheckDeposits, None))),
    );
    assert!(d[0]
        .body_text
        .as_deref()
        .unwrap()
        .contains("まだ未入金とは決まっていません"));
    let d = assemble(
        &task("cs"),
        To::Cs,
        &Ok(Some(notice(OverdueAction::Reminder, Some("x")))),
    );
    assert!(d[0]
        .body_text
        .as_deref()
        .unwrap()
        .contains("期日 2026-11-30 を過ぎても入金が確かめられていません"));
}

/// 経理の印を添える。印だけでは催促の案を作らず、シートと違えば両方を書く (D185)
#[test]
fn 経理の印とシートの照らしが違えば両方を書く() {
    let mark = |value: &str| FlowRecordValue {
        deal_id: "900".into(),
        kind: records::PAYMENT_CHECK.into(),
        sub_id: String::new(),
        value: value.into(),
        by: "acct@example.com".into(),
        at: "2026-12-14T01:00:00Z".into(),
    };
    let run = |to: To, name: &str, found, value: &str| {
        let d = assemble(&task(name), to, &found);
        with_mark(d, to, &found, Some(&mark(value)))
    };
    let late = || Ok(Some(notice(OverdueAction::CheckDeposits, None)));
    let clash = |d: &[FlowDraft]| d[0].warnings[0].contains("食い違っています");
    // シートが無い: 印だけでは催促の案を出さない
    let d = run(
        To::Ops,
        "ops",
        Err("シートがありません".into()),
        records::NOT_PAID,
    );
    assert_eq!((d.len(), d[0].kind), (1, FlowDraftKind::Checklist));
    let body = d[0].body_text.as_deref().unwrap();
    assert!(body.contains("まだ入っていない") && body.contains("催促の案は出していません"));
    assert!(d[0].warnings.iter().any(|w| w.contains("期日は仮です")) && !clash(&d));
    // 食い違い: シートは未入金・印は確かめた / シートに無い・印はまだ
    assert!(clash(&run(To::Ops, "ops", late(), records::PAID)));
    assert!(clash(&run(To::Cs, "cs", Ok(None), records::NOT_PAID)));
    assert!(!clash(&run(To::Ops, "ops", late(), records::NOT_PAID)));
    // CS には印を入れた人・額を出さない
    let cs = text(&run(To::Cs, "cs", late(), records::PAID));
    assert!(!cs.contains("acct@") && !cs.contains("円"), "{cs}");
}

#[tokio::test]
async fn シートが無ければ読めないと出す() {
    let ctx = DraftCtx::for_test(None, None);
    let d = DRAFTER.build(&task("ops"), &ctx).await.unwrap();
    assert_eq!(d[0].id, "check");
    assert!(
        d[0].warnings[0].contains("経理の入金のシート"),
        "{:?}",
        d[0].warnings
    );
    let mut t = task("ops");
    t.key = "J16e:900:x".into();
    assert!(DRAFTER.build(&t, &ctx).await.is_err());
}
