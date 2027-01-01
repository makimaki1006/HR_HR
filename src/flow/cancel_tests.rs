//! 契約のキャンセルの流れ (D286)。値はすべて架空。

use std::sync::Arc;

use super::super::detect::CompanyDeal;
use super::super::records::*;
use super::*;

const DEAL: &str = "9001";

fn date(s: &str) -> Option<NaiveDate> {
    s.parse().ok()
}

fn at(day: &str) -> DateTime<FixedOffset> {
    midnight(date(day).unwrap()) + Duration::hours(10)
}

fn rec(kind: &str, value: impl ToString, day: &str) -> FlowRecordValue {
    FlowRecordValue {
        deal_id: DEAL.into(),
        kind: kind.into(),
        sub_id: String::new(),
        value: value.to_string(),
        by: "cs@example.com".into(),
        at: at(day).to_rfc3339(),
    }
}

/// 2027-01-05 の申し出。`amount` が 0 なら返金なし
fn request(amount: u64, day: &str) -> FlowRecordValue {
    let amount = (amount > 0).then_some(amount);
    let v = serde_json::json!({"reason": "採用をやめる", "refund": amount.is_some(),
        "amount": amount, "asked_on": "2027-01-05", "wish": ""});
    rec(CANCEL_REQUEST, v, day)
}

fn answer(kind: &str, decision: &str, amount: u64, day: &str) -> FlowRecordValue {
    let amount = (amount > 0).then_some(amount);
    let v = serde_json::json!({"decision": decision, "note": "", "asked_on": "2027-01-05",
        "refund": amount.is_some(), "amount": amount});
    rec(kind, v, day)
}

/// 納品管理の契約 (2026-12-01〜2027-05-31)
fn contract(stage: &str) -> FlowRecord {
    let props = [
        (CONTRACT_START, "2026-12-01"),
        (CONTRACT_END, "2027-05-31"),
        ("consultant", "201"),
    ];
    FlowRecord {
        id: DEAL.into(),
        title: "架空取引".into(),
        pipeline: DELIVERY[0].into(),
        stage: stage.into(),
        props: props.map(|(k, v)| (k.into(), v.into())).into(),
        ..Default::default()
    }
}

/// 計上の取引。`kind` が「キャンセル」なら名前に入れる
fn booking(id: &str, kind: &str, stage: &str, start: &str, created: &str) -> CompanyDeal {
    CompanyDeal {
        id: id.into(),
        pipeline: BOOKING.into(),
        stage: stage.into(),
        title: format!("架空取引 {kind}"),
        created_ms: at(created).timestamp_millis(),
        contract_start: date(start),
        contract_type: kind.into(),
        stage_entered: Some(at(created)),
        ..Default::default()
    }
}

fn company(deals: Vec<CompanyDeal>) -> DealCompanies {
    DealCompanies {
        companies: vec!["700".into()],
        deals: Some(Arc::new(deals)),
        ..Default::default()
    }
}

const RUNNING: &str = "52016153";
const CHECKING: &str = "53282375";

fn stages() -> Stages {
    Stages {
        refunded: Some("9999".into()),
        shown: [CHECKING, "53292313", BOOKED].map(String::from).into(),
        names: HashMap::from([("900001".to_string(), "計上済み".to_string())]),
    }
}

fn run_with(own: &[FlowRecordValue], stage: &str, near: Option<DealCompanies>) -> Cancel {
    let deals = HashMap::from([(DEAL.to_string(), contract(stage))]);
    let cal = BusinessCalendar::default();
    judge(
        own,
        &deals,
        |_| near.as_ref(),
        &[],
        &stages(),
        &cal,
        date("2027-01-20").unwrap(),
    )
}

fn run(own: &[FlowRecordValue], deals: Vec<CompanyDeal>) -> Cancel {
    run_with(own, RUNNING, Some(company(deals)))
}

/// 出ている段
fn steps(c: &Cancel) -> Vec<RecordSource> {
    use RecordSource::*;
    [
        CancelManager,
        CancelHead,
        CancelDoc,
        CancelReply,
        CancelBook,
        CancelRefund,
        CancelClose,
    ]
    .into_iter()
    .filter(|s| c.rows.contains_key(s))
    .collect()
}

fn start(c: &Cancel, s: RecordSource) -> NaiveDate {
    let r = &c.rows[&s][0];
    day_of(r, s.start_property()).unwrap()
}

use RecordSource::*;

#[test]
fn 七段が順に出て_最後は行も止めた印も残らない() {
    let mut own = vec![request(50_000, "2027-01-05")];
    let c = run(&own, vec![]);
    assert_eq!(steps(&c), [CancelManager, CancelHead]);
    assert!(c.hold.contains(DEAL));
    // 片方だけの承認では合意書へ進まない。もう片方の行だけが残る
    own.push(answer(CANCEL_OK_MANAGER, "approve", 50_000, "2027-01-06"));
    assert_eq!(steps(&run(&own, vec![])), [CancelHead]);
    own.push(answer(CANCEL_OK_HEAD, "approve", 50_000, "2027-01-07"));
    let c = run(&own, vec![]);
    assert_eq!(steps(&c), [CancelDoc]);
    assert_eq!(start(&c, CancelDoc), date("2027-01-07").unwrap());
    // 送って 5 営業日で返事の確かめ。合意書が返らない間は残る
    own.push(rec(CANCEL_DOC_SENT, "2027-01-08", "2027-01-08"));
    let c = run(&own, vec![]);
    assert_eq!(steps(&c), [CancelReply]);
    assert_eq!(start(&c, CancelReply), date("2027-01-15").unwrap());
    own.push(rec(CANCEL_DOC_RETURNED, "2027-01-18", "2027-01-18"));
    assert_eq!(steps(&run(&own, vec![])), [CancelBook]);
    // 作ったキャンセルの取引が 1 次チェックにいる間は、今ある計上の行に任せる
    let cancel = |stage: &str| booking("51", "キャンセル", stage, "2026-12-01", "2027-01-19");
    let c = run(&own, vec![cancel(CHECKING)]);
    assert!(steps(&c).is_empty());
    assert!(c.hold.contains(DEAL));
    // 計上済: 返金と、納品管理を閉じる。承認は計上の取引に写る
    let c = run(&own, vec![cancel(BOOKED)]);
    assert_eq!(steps(&c), [CancelRefund, CancelClose]);
    let a = CancelApproval::parse(&c.approved["51"].value).unwrap();
    assert_eq!(
        (a.approved_on.as_str(), a.reason.as_str()),
        ("2027-01-07", "採用をやめる")
    );
    let due = &c.rows[&CancelRefund][0].props[REFUND_DUE_ON];
    assert_eq!(due, "2027-02-18");
    // 合意書の返金日があれば、その日が期限
    own.push(rec(CANCEL_REFUND_DUE, "2027-01-29", "2027-01-18"));
    let c = run(&own, vec![cancel(BOOKED)]);
    assert_eq!(c.rows[&CancelRefund][0].props[REFUND_DUE_ON], "2027-01-29");
    // 債権が「返金済」でも、返金・相殺を入れても、返金の行は消える
    let paid = CompanyDeal {
        pipeline: "21755268".into(),
        ..booking("61", "", "9999", "2026-12-01", "2027-01-25")
    };
    assert_eq!(steps(&run(&own, vec![cancel(BOOKED), paid])), [CancelClose]);
    let how = r#"{"on":"2027-01-25","how":"offset"}"#;
    own.push(rec(CANCEL_REFUNDED, how, "2027-01-25"));
    assert_eq!(steps(&run(&own, vec![cancel(BOOKED)])), [CancelClose]);
    let closed = run_with(&own, "52016158", Some(company(vec![cancel(BOOKED)])));
    assert!(steps(&closed).is_empty());
}

#[test]
fn 見送りなら行が全部消えて止めた行が戻り_相談を直せば聞き直す() {
    let mut own = vec![
        request(50_000, "2027-01-05"),
        answer(CANCEL_OK_MANAGER, "approve", 50_000, "2027-01-06"),
        answer(CANCEL_OK_HEAD, "decline", 50_000, "2027-01-06"),
    ];
    let c = run(&own, vec![]);
    assert!(steps(&c).is_empty() && c.hold.is_empty());
    // 額を直した: 前の答えは両方とも効かない。返金なしに直したら、事業部長の行は出ない
    own[0] = request(30_000, "2027-01-08");
    assert_eq!(steps(&run(&own, vec![])), [CancelManager, CancelHead]);
    assert!(is_stale(&own, &own[1]) && is_stale(&own, &own[2]));
    own[0] = request(0, "2027-01-08");
    assert_eq!(steps(&run(&own, vec![])), [CancelManager]);
    // 理由だけを直した: 承認は残り、見送りは聞き直す
    own[0] = request(50_000, "2027-01-08");
    let c = run(&own, vec![]);
    assert_eq!(steps(&c), [CancelHead]);
    assert!(c.hold.contains(DEAL));
    // 取り消したら何も残らない
    own[0].value.clear();
    let c = run(&own, vec![]);
    assert!(steps(&c).is_empty() && c.hold.is_empty() && c.problems.is_empty());
}

fn approved(amount: u64) -> Vec<FlowRecordValue> {
    vec![
        request(amount, "2027-01-05"),
        answer(CANCEL_OK_MANAGER, "approve", amount, "2027-01-06"),
        rec(CANCEL_DOC_SENT, "2027-01-07", "2027-01-07"),
        rec(CANCEL_DOC_RETURNED, "2027-01-08", "2027-01-08"),
    ]
}

#[test]
fn 返金なしは一人の承認で進み_返金の行を出さない() {
    let own = approved(0);
    assert_eq!(steps(&run(&own[..1], vec![])), [CancelManager]);
    assert_eq!(steps(&run(&own[..2], vec![])), [CancelDoc]);
    let booked = booking("51", "キャンセル", BOOKED, "2026-12-01", "2027-01-12");
    assert_eq!(steps(&run(&own, vec![booked])), [CancelClose]);
}

#[test]
fn 分けて作ったキャンセルも_途中の月から始まるキャンセルも照らす() {
    let own = approved(0);
    let part =
        |id: &str, stage: &str, start: &str| booking(id, "キャンセル", stage, start, "2027-01-12");
    // 2 件のうち 1 件がまだなら、計上済とはみなさない
    let c = run(
        &own,
        vec![
            part("51", BOOKED, "2027-02-01"),
            part("52", CHECKING, "2027-03-01"),
        ],
    );
    assert!(steps(&c).is_empty());
    let c = run(
        &own,
        vec![
            part("51", BOOKED, "2027-02-01"),
            part("52", BOOKED, "2027-03-01"),
        ],
    );
    assert_eq!(steps(&c), [CancelClose]);
    assert_eq!(c.approved.len(), 2);
    // 次の期間だけのキャンセルなら、今の契約は満了の日まで閉じない
    let c = run(&own, vec![part("51", BOOKED, "2027-06-01")]);
    assert_eq!(start(&c, CancelClose), date("2027-05-31").unwrap());
    // 元の計上の取引を、そのままキャンセルへ移した
    let moved = CompanyDeal {
        stage_entered: Some(at("2027-01-12")),
        ..booking("50", "新規契約", BOOKED, "2026-12-01", "2026-11-20")
    };
    assert_eq!(steps(&run(&own, vec![moved])), [CancelClose]);
    // 申し出より前のキャンセル・期間の外のキャンセル・別の契約 (同じ日に始まる納品管理が先にある) は、この契約のものでない
    let before = booking("51", "キャンセル", BOOKED, "2026-12-01", "2026-12-20");
    let far = part("52", BOOKED, "2027-08-01");
    let other = CompanyDeal {
        pipeline: DELIVERY[0].into(),
        ..booking("53", "", RUNNING, "2027-02-01", "2027-01-06")
    };
    let c = run(
        &own,
        vec![before, far, other, part("54", BOOKED, "2027-02-01")],
    );
    assert_eq!(steps(&c), [CancelBook]);
    assert!(c.approved.is_empty());
    assert!(c.rows[&CancelBook][0].title.contains(WHICH));
}

#[test]
fn 契約し直したら閉じる行を出さず止めた行を戻し_別の新しい計上なら確かめる文を添える() {
    let own = approved(50_000);
    let mut own = own;
    own.push(answer(CANCEL_OK_HEAD, "approve", 50_000, "2027-01-06"));
    let cancel = || booking("51", "キャンセル", BOOKED, "2026-12-01", "2027-01-12");
    let again = booking("71", "再契約", "53282376", "2027-02-01", "2027-01-15");
    let c = run(&own, vec![cancel(), again]);
    // 返金は済んでいないので残る
    assert_eq!(steps(&c), [CancelRefund]);
    assert!(c.hold.is_empty());
    // 別の拠点の契約の続きは、この契約の続きとみなさない
    let branch = CompanyDeal {
        pipeline: DELIVERY[0].into(),
        contract_end: date("2027-01-31"),
        ..booking("80", "", RUNNING, "2026-11-01", "2026-10-20")
    };
    own.push(rec(CANCEL_BOOKING, "51", "2027-01-13"));
    let renewed = booking("71", "継続契約", "53282376", "2027-02-01", "2027-01-15");
    let c = run(&own, vec![cancel(), branch, renewed]);
    assert_eq!(steps(&c), [CancelRefund, CancelClose]);
    let another = booking("71", "新規契約", "53282376", "2027-02-01", "2027-01-15");
    let c = run(&own, vec![cancel(), another]);
    assert_eq!(steps(&c), [CancelRefund, CancelClose]);
    assert!(c.rows[&CancelClose][0].title.contains("新しい計上"));
    assert!(c.hold.contains(DEAL));
}

#[test]
fn 別の会社に付いた計上は見つからないままにし_計上の側で会社の結び付きを知らせる() {
    let own = approved(0);
    let deals = HashMap::from([(DEAL.to_string(), contract(RUNNING))]);
    let booked = |id: &str| FlowRecord {
        id: id.into(),
        pipeline: BOOKING.into(),
        stage: BOOKED.into(),
        title: "架空取引 キャンセル".into(),
        props: [
            (CONTRACT_START, "2026-12-01"),
            ("createdate", "2027-01-12T01:00:00Z"),
            (CURRENT_STAGE_ENTERED, "2027-01-12T01:00:00Z"),
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .into(),
        ..Default::default()
    };
    let rows = [booked("51"), booked("52")];
    let (mine, wrong) = (company(vec![]), company(vec![]));
    let cal = BusinessCalendar::default();
    let c = judge(
        &own,
        &deals,
        |id| Some(if id == DEAL { &mine } else { &wrong }),
        &rows,
        &stages(),
        &cal,
        date("2027-01-20").unwrap(),
    );
    assert_eq!(steps(&c), [CancelBook]);
    assert!(
        c.notes["51"].contains("元の契約が見つかりません。会社の結び付きか契約開始日を確かめる")
    );
    // 取引の多い会社は全部を読まないので、計上のキャンセルだけを会社の番号で照らす
    let big = |c: &str| DealCompanies {
        companies: vec![c.into()],
        many: true,
        ..Default::default()
    };
    let (mine, other) = (big("700"), big("800"));
    let of = |id: &str| Some(if id == "52" { &other } else { &mine });
    let c = judge(
        &own,
        &deals,
        of,
        &rows,
        &stages(),
        &cal,
        date("2027-01-20").unwrap(),
    );
    // どの契約の分かは見分けられないので、承認を写さず、計上の行も残す
    assert_eq!(steps(&c), [CancelBook]);
    assert!(c.rows[&CancelBook][0].title.contains("取引が多く"));
    assert!(c.approved.is_empty() && c.notes["51"].contains(WHICH));
    assert!(!c.notes.contains_key("52"));
    // 番号を入れれば決まる。別の会社の番号は使わない
    let mut own = own;
    own.push(rec(CANCEL_BOOKING, "51,52", "2027-01-13"));
    let day = date("2027-01-20").unwrap();
    let c = judge(&own, &deals, of, &rows, &stages(), &cal, day);
    assert_eq!(steps(&c), [CancelBook]);
    assert!(c.rows[&CancelBook][0].title.contains("番号 52 の取引"));
    own.pop();
    own.push(rec(CANCEL_BOOKING, "51", "2027-01-13"));
    let c = judge(&own, &deals, of, &rows, &stages(), &cal, day);
    assert_eq!(steps(&c), [CancelClose]);
    assert!(c.approved.contains_key("51") && !c.approved.contains_key("52"));
    assert!(c.notes["51"].contains("入れ直しは要りません"));
    assert!(c.rows[&CancelClose][0]
        .title
        .contains("続きの契約が無いかを確かめる"));
}

#[test]
fn 会社を確かめられない回と_会社の無い契約と_読めない取引を黙って落とさない() {
    let own = approved(0);
    let c = run_with(&own, RUNNING, None);
    assert!(steps(&c).is_empty() && c.problems[0].contains("確かめられていません"));
    let c = run_with(&own, RUNNING, Some(DealCompanies::default()));
    assert!(c.rows[&CancelBook][0]
        .title
        .contains("会社か契約開始日が無い"));
    let c = judge(
        &own,
        &HashMap::new(),
        |_| None,
        &[],
        &stages(),
        &BusinessCalendar::default(),
        date("2027-01-20").unwrap(),
    );
    assert!(c.problems[0].contains("読めません"));
    assert!(c.hold.contains(DEAL));
}

#[test]
fn 入れる前の確かめ() {
    let own = [request(50_000, "2027-01-05")];
    let ok = answer(CANCEL_OK_MANAGER, "approve", 50_000, "2027-01-06").value;
    let old = answer(CANCEL_OK_MANAGER, "approve", 10_000, "2027-01-06").value;
    assert!(refuse(&own, CANCEL_OK_MANAGER, &ok).is_none());
    assert!(refuse(&own, CANCEL_OK_MANAGER, &old)
        .unwrap()
        .contains("直されています"));
    assert!(refuse(&[], CANCEL_OK_MANAGER, &ok)
        .unwrap()
        .contains("相談がありません"));
    assert!(refuse(&own, CANCEL_DOC_SENT, "2027-01-06")
        .unwrap()
        .contains("そろっていません"));
    assert!(refuse(&own, CANCEL_DOC_SENT, "").is_none());
    assert!(refuse(&[], ORDER_SENT, "2027-01-06").is_none());
    // 形: 返金ありは額が要る・返金なしに額は付けられない・理由は空にできない
    for (reason, refund, amount, good) in [
        ("a", true, Some(1), true),
        ("a", true, None, false),
        ("a", false, Some(1), false),
        (" ", false, None, false),
    ] {
        let v = serde_json::json!({"reason": reason, "refund": refund, "amount": amount,
            "asked_on": "2026-12-01", "wish": ""});
        assert_eq!(
            validate("1", CANCEL_REQUEST, "", &v.to_string()).is_ok(),
            good
        );
    }
}

/// D290
#[test]
fn 合意書を出さないと入れれば計上へ進み_取り消せば戻る() {
    let mut own = approved(0);
    own.truncate(2);
    own.push(rec(
        CANCEL_DOC_SKIPPED,
        "始まる前の申し出のため",
        "2027-01-08",
    ));
    let c = run(&own, vec![]);
    assert_eq!(steps(&c), [CancelBook]);
    assert_eq!(start(&c, CancelBook), date("2027-01-08").unwrap());
    // 送った後で、返らないまま出さないことにした
    own.push(rec(CANCEL_DOC_SENT, "2027-01-07", "2027-01-07"));
    assert_eq!(steps(&run(&own, vec![])), [CancelBook]);
    own.pop();
    // 出さないと入れた後で、やはり送った: 返事を待つ
    own.push(rec(CANCEL_DOC_SENT, "2027-01-12", "2027-01-12"));
    let c = run(&own, vec![]);
    assert_eq!(steps(&c), [CancelReply]);
    assert!(is_stale(&own, &own[2]));
    own.pop();
    own[2].value.clear();
    assert_eq!(steps(&run(&own, vec![])), [CancelDoc]);
    // 承認の前には入れられず、承認をやり直したら前の分は使わない
    assert!(refuse(&own[..1], CANCEL_DOC_SKIPPED, "理由").is_some());
    own[2] = rec(CANCEL_DOC_SKIPPED, "理由", "2027-01-05");
    assert!(is_stale(&own, &own[2]));
    assert_eq!(steps(&run(&own, vec![])), [CancelDoc]);
}

/// D291
#[test]
fn 満了が近い相談の行には満了の日を添え_返事待ちでも満了の日には行が出る() {
    let on = |own: &[FlowRecordValue], deals: Vec<CompanyDeal>, today: &str| {
        let contracts = HashMap::from([(DEAL.to_string(), contract(RUNNING))]);
        let near = company(deals);
        let cal = BusinessCalendar::default();
        judge(
            own,
            &contracts,
            |_| Some(&near),
            &[],
            &stages(),
            &cal,
            date(today).unwrap(),
        )
    };
    let own = approved(0);
    // 満了は 5/31 (月)。10 営業日前は 5/17
    for (today, want) in [
        ("2027-05-16", "架空取引（返金なし）"),
        ("2027-05-17", "架空取引（返金なし・契約の満了日 05/31）"),
        (
            "2027-06-01",
            "架空取引（返金なし・契約の満了日 05/31 を過ぎています）",
        ),
    ] {
        let c = on(&own[..1], vec![], today);
        assert_eq!(c.rows[&CancelManager][0].title, want, "{today}");
        assert!(c.hold.contains(DEAL));
    }
    // 計上の行にも添える
    let booked = booking("51", "キャンセル", CHECKING, "2026-12-01", "2027-01-12");
    let c = on(&own, vec![booked], "2027-06-01");
    assert_eq!(c.ends["51"], "（契約の満了日 05/31 を過ぎています）");
    // 合意書の返事を待つ間に満了する
    let sent = [
        own[0].clone(),
        own[1].clone(),
        rec(CANCEL_DOC_SENT, "2027-05-28", "2027-05-28"),
    ];
    let c = on(&sent, vec![], "2027-05-31");
    assert_eq!(start(&c, CancelReply), date("2027-05-31").unwrap());
}

/// 同じ会社・同じ期間の、別の拠点の契約
fn site_b() -> CompanyDeal {
    CompanyDeal {
        pipeline: DELIVERY[0].into(),
        contract_end: date("2027-05-31"),
        ..booking("9002", "別拠点", RUNNING, "2026-12-01", "2026-11-20")
    }
}

fn close_title(c: &Cancel) -> &str {
    &c.rows[&CancelClose][0].title
}

/// PR #889 のレビュー 1・2
#[test]
fn 同じ会社に契約が二つあれば決めずに残し_番号を入れれば決まる() {
    let mut other = contract(RUNNING);
    other.id = "9002".into();
    let deals = HashMap::from([
        (DEAL.to_string(), contract(RUNNING)),
        ("9002".to_string(), other),
    ]);
    let a = CompanyDeal {
        id: DEAL.into(),
        ..site_b()
    };
    let cancel = booking("51", "キャンセル", BOOKED, "2026-12-01", "2027-01-12");
    let near = company(vec![a, site_b(), cancel]);
    let b51 = FlowRecord {
        id: "51".into(),
        pipeline: BOOKING.into(),
        stage: BOOKED.into(),
        props: [(CONTRACT_START.to_string(), "2026-12-01".to_string())].into(),
        ..Default::default()
    };
    let on = |own: &[FlowRecordValue]| {
        let (cal, day) = (BusinessCalendar::default(), date("2027-01-20").unwrap());
        judge(
            own,
            &deals,
            |_| Some(&near),
            std::slice::from_ref(&b51),
            &stages(),
            &cal,
            day,
        )
    };
    let of_b = |own: Vec<FlowRecordValue>| {
        own.into_iter().map(|r| FlowRecordValue {
            deal_id: "9002".into(),
            ..r
        })
    };
    // 相談は A だけ: 承認を写さず J15b を残す。計上の行も残る
    let c = on(&approved(0));
    assert_eq!(steps(&c), [CancelBook]);
    assert!(c.approved.is_empty() && c.notes["51"].contains(WHICH));
    // 2 つとも相談中で計上は 1 件: どちらの計上の行も残る
    let mut own = approved(0);
    own.extend(of_b(approved(0)));
    let c = on(&own);
    assert_eq!(
        (steps(&c), c.rows[&CancelBook].len()),
        (vec![CancelBook], 2)
    );
    // A の分と入れた: A は先へ進み、B の計上の行は残る
    own.push(rec(CANCEL_BOOKING, "51", "2027-01-13"));
    let c = on(&own);
    assert_eq!(steps(&c), [CancelBook, CancelClose]);
    assert_eq!(c.rows[&CancelBook][0].id, "9002");
    assert_eq!(c.rows[&CancelClose][0].id, DEAL);
    assert!(c.approved.contains_key("51"));
    // 2 つの相談に同じ計上を入れても、両方には使わない
    own.extend(of_b(vec![rec(CANCEL_BOOKING, "51", "2027-01-14")]));
    let c = on(&own);
    assert!(c.rows[&CancelBook][0]
        .title
        .contains("番号 51 は、ほかの相談にも"));
    assert_eq!(
        (steps(&c), c.rows[&CancelBook].len()),
        (vec![CancelBook], 2)
    );
    assert!(c.approved.is_empty());
}

/// 同じ期間の請負の取引は、別の契約とみなさない
#[test]
fn 同じ契約の請負の取引があっても決まる() {
    let note = CompanyDeal {
        pipeline: DELIVERY[1].into(),
        ..site_b()
    };
    let cancel = booking("51", "キャンセル", BOOKED, "2026-12-01", "2027-01-12");
    assert_eq!(steps(&run(&approved(0), vec![note, cancel])), [CancelClose]);
}

/// PR #889 のレビュー 2 (返金)
#[test]
fn 別の契約の返金済では返金の行を消さない() {
    let mut own = approved(50_000);
    own.push(answer(CANCEL_OK_HEAD, "approve", 50_000, "2027-01-06"));
    own.push(rec(CANCEL_BOOKING, "51", "2027-01-13"));
    let paid = CompanyDeal {
        pipeline: "21755268".into(),
        ..booking("70", "", "9999", "2026-12-01", "2027-01-15")
    };
    let cancel = booking("51", "キャンセル", BOOKED, "2026-12-01", "2027-01-12");
    let c = run(&own, vec![site_b(), paid.clone(), cancel.clone()]);
    assert_eq!(steps(&c), [CancelRefund, CancelClose]);
    assert_eq!(steps(&run(&own, vec![paid, cancel])), [CancelClose]);
}

/// PR #889 のレビュー 1・3・4
#[test]
fn 契約し直しの後のキャンセルは結び付けず_言い切れない続きは確かめて閉じないと入れられる() {
    let mut own = approved(0);
    let cancel = || booking("51", "キャンセル", BOOKED, "2026-12-01", "2027-01-12");
    let fix = || booking("80", "キャンセル", BOOKED, "2027-03-01", "2027-03-10");
    let again = || booking("60", "再契約", CHECKING, "2026-12-01", "2027-01-15");
    // 契約し直した後の、金額の直しのキャンセル: 前の承認を写さず、止めた行も戻したまま
    let c = run(&own, vec![cancel(), again(), fix()]);
    assert!(steps(&c).is_empty() && c.hold.is_empty());
    assert!(c.approved.contains_key("51") && !c.approved.contains_key("80"));
    // 契約し直しの計上を先に作ってからキャンセルした
    let first = booking("60", "新規契約", CHECKING, "2026-12-01", "2027-01-11");
    let c = run(&own, vec![first.clone(), cancel()]);
    assert_eq!(steps(&c), [CancelClose]);
    assert!(close_title(&c).contains("閉じる前に、続きの契約が無いかを確かめる"));
    // 次の期間の分をキャンセルした後、別の拠点が同じ開始日で新しく契約した
    let next = booking("51", "キャンセル", BOOKED, "2027-06-01", "2027-01-12");
    let new = booking("61", "新規契約", CHECKING, "2027-06-01", "2027-01-15");
    let c = run(&own, vec![next, new]);
    assert!(close_title(&c).contains("閉じる前に、続きの契約が無いかを確かめる"));
    // 閉じないと入れた: 行が消え、止めた行が戻る。後のキャンセルは結び付けない
    own.push(rec(CANCEL_KEPT, "契約し直した", "2027-01-18"));
    let c = run(&own, vec![first, cancel(), fix()]);
    assert!(steps(&c).is_empty() && c.hold.is_empty());
    assert!(!c.approved.contains_key("80"));
}

/// PR #889 のレビュー「一緒に直すとよい」
#[test]
fn 申し出より前の計上と_行の出ないステージの計上は_計上の行に書いて残す() {
    let own = approved(0);
    let before = booking("51", "キャンセル", BOOKED, "2026-12-01", "2027-01-04");
    let c = run(&own, vec![before]);
    assert_eq!(steps(&c), [CancelBook]);
    assert!(c.rows[&CancelBook][0].title.contains("もう 1 件作らず"));
    let odd = booking("51", "キャンセル", "900001", "2026-12-01", "2027-01-12");
    let c = run(&own, vec![odd]);
    assert_eq!(steps(&c), [CancelBook]);
    assert!(c.rows[&CancelBook][0].title.contains("「計上済み」にあり"));
}

/// PR #889 の続き 1・3
#[test]
fn 閉じないと入れた契約だけに印を付け_合わない番号には理由を添えて先へ進める() {
    let cancel = |start: &str, created: &str| booking("51", "キャンセル", BOOKED, start, created);
    let j15b = |c: &Cancel| c.notes.get("51").cloned().unwrap_or_default();
    let b51 = FlowRecord {
        id: "51".into(),
        pipeline: BOOKING.into(),
        stage: BOOKED.into(),
        ..Default::default()
    };
    let on = |own: &[FlowRecordValue], deals: Vec<CompanyDeal>| {
        let near = company(deals);
        let all = HashMap::from([(DEAL.to_string(), contract(RUNNING))]);
        let (cal, day) = (BusinessCalendar::default(), date("2027-01-20").unwrap());
        let b = std::slice::from_ref(&b51);
        judge(own, &all, |_| Some(&near), b, &stages(), &cal, day)
    };
    let mut own = approved(0);
    own.push(rec(CANCEL_BOOKING, "51", "2027-01-13"));
    let mine = || cancel("2026-12-01", "2027-01-12");
    let c = on(&own, vec![mine()]);
    assert!(c.kept.is_empty() && !close_title(&c).contains("この契約の分か"));
    // 期間が同じ別の契約があるときは、番号で決めてもらう所なので注意しない
    let c = on(&own, vec![site_b(), mine()]);
    assert!(!close_title(&c).contains("この契約の分か"));

    let old = CompanyDeal {
        contract_end: date("2026-11-30"),
        contract_start: date("2026-06-01"),
        ..site_b()
    };
    let (other, out, early) = (
        "同じ会社の別の契約の期間に始まっています",
        "この契約の期間に始まっていません",
        "お客様の申し出の日より前に作られています",
    );
    for (deals, yes, no) in [
        (
            vec![old.clone(), cancel("2026-07-01", "2027-01-12")],
            vec![other],
            vec![out, early],
        ),
        (
            vec![cancel("2026-07-01", "2027-01-12")],
            vec![out],
            vec![other, early],
        ),
        (
            vec![cancel("2026-12-01", "2027-01-04")],
            vec![early],
            vec![other, out],
        ),
        (
            vec![old, cancel("2026-07-01", "2026-12-20")],
            vec![other, early],
            vec![out],
        ),
    ] {
        let c = on(&own, deals);
        // 断らずに先へ進み、行と計上の行の両方に理由が出る
        assert_eq!(steps(&c), [CancelClose]);
        assert!(c.approved.contains_key("51"));
        for title in [close_title(&c).to_string(), j15b(&c)] {
            assert!(title.contains("この契約の分か確かめてください"), "{title}");
            assert!(yes.iter().all(|t| title.contains(t)), "{title}");
            assert!(!no.iter().any(|t| title.contains(t)), "{title}");
        }
    }
    // 1 件でも見つからなければ、その番号を名指しして、見つかった分だけでは進めない
    own.pop();
    own.push(rec(CANCEL_BOOKING, "51,52", "2027-01-13"));
    let c = on(&own, vec![mine()]);
    assert_eq!(steps(&c), [CancelBook]);
    let title = &c.rows[&CancelBook][0].title;
    assert!(
        title.contains("番号 52 の取引") && !title.contains("51"),
        "{title}"
    );
    assert!(c.approved.is_empty() && c.hold.contains(DEAL));
    assert!(j15b(&c).contains("番号 52 の取引"));
    let second = CompanyDeal {
        id: "52".into(),
        ..cancel("2027-03-01", "2027-01-12")
    };
    let c = on(&own, vec![mine(), second]);
    assert_eq!(steps(&c), [CancelClose]);
    assert!(c.approved.contains_key("51") && c.approved.contains_key("52"));

    // 続きの契約と言い切れれば、「閉じない」を入れなくても同じ印が付く。言い切れなければ付かない
    let next = |kind: &str| booking("60", kind, CHECKING, "2027-02-01", "2027-01-15");
    let own = approved(0);
    let c = on(&own, vec![mine(), next("継続契約")]);
    assert!(c.kept.contains(DEAL) && c.hold.is_empty() && steps(&c).is_empty());
    let c = on(&own, vec![mine(), next("新規契約")]);
    assert!(c.kept.is_empty() && c.hold.contains(DEAL));
    let mut own = own;
    own.push(rec(CANCEL_KEPT, "契約し直した", "2027-01-18"));
    let c = on(&own, vec![mine()]);
    assert!(c.kept.contains(DEAL) && c.hold.is_empty());
}

/// PR #890 のレビューの 22 場面と、続きの契約の納品管理の見分け。
/// 左から: 出る段・承認が写る計上・ふだんの行が戻るか・行の題に入る文
#[test]
fn 番号と続きの契約の場面ごとに_出る行と戻る行が決まる() {
    let c =
        |id: &str, start: &str, created: &str| booking(id, "キャンセル", BOOKED, start, created);
    let a = || c("51", "2026-12-01", "2027-01-12");
    let b = || c("52", "2027-03-01", "2027-01-12");
    let staged = |stage: &str| CompanyDeal {
        stage: stage.into(),
        ..b()
    };
    let n = |num: &str| {
        let mut own = approved(0);
        own.push(rec(CANCEL_BOOKING, num, "2027-01-13"));
        own
    };
    let check =
        |name: &str, c: Cancel, want: &[RecordSource], ids: &[&str], kept: bool, text: &str| {
            assert_eq!(steps(&c), want, "{name}");
            let mut got: Vec<&str> = c.approved.keys().map(String::as_str).collect();
            got.sort();
            assert_eq!(got, ids, "{name}");
            assert_eq!(
                (c.kept.contains(DEAL), c.hold.contains(DEAL)),
                (kept, !kept),
                "{name}"
            );
            let titles: String = c
                .rows
                .values()
                .flatten()
                .map(|r| r.title.as_str())
                .collect();
            assert!(titles.contains(text), "{name}: {titles}");
            if text.is_empty() {
                assert!(!titles.contains("確かめ"), "{name}: {titles}");
            }
        };
    let two = ["51", "52"];
    let close = [CancelClose];
    let book = [CancelBook];

    // 番号 2 件 (1〜11)
    let on = |d: Vec<CompanyDeal>| run(&n("51,52"), d);
    check("1 正しい 2 件", on(vec![a(), b()]), &close, &two, false, "");
    check(
        "2 片方が発生中",
        on(vec![a(), staged("53292313")]),
        &[],
        &two,
        false,
        "",
    );
    check(
        "3 片方が 1 次チェック",
        on(vec![a(), staged(CHECKING)]),
        &[],
        &two,
        false,
        "",
    );
    let plain = CompanyDeal {
        title: "架空取引".into(),
        ..staged(CHECKING)
    };
    check(
        "4 名前にキャンセルなし",
        on(vec![a(), plain]),
        &book,
        &[],
        false,
        "番号 52 の取引",
    );
    let later = c("52", "2027-06-01", "2027-01-12");
    check(
        "5 片方が次の期間",
        on(vec![a(), later]),
        &close,
        &two,
        false,
        "",
    );
    let blank = CompanyDeal {
        contract_start: None,
        ..b()
    };
    check(
        "6 片方の開始日が空",
        on(vec![a(), blank]),
        &close,
        &two,
        false,
        "",
    );
    let early = c("51", "2026-12-01", "2027-01-04");
    let d = vec![early, b()];
    check(
        "7 片方が申し出より前",
        on(d),
        &close,
        &two,
        false,
        "申し出の日より前に作られています",
    );
    check(
        "8 別の契約がある会社",
        on(vec![site_b(), a(), b()]),
        &close,
        &two,
        false,
        "",
    );
    check(
        "9 片方がほかの会社",
        on(vec![a()]),
        &book,
        &[],
        false,
        "番号 52 の取引",
    );
    let fr = |id: &str| FlowRecord {
        id: id.into(),
        title: "架空取引 キャンセル".into(),
        pipeline: BOOKING.into(),
        stage: BOOKED.into(),
        props: [
            (CONTRACT_START, "2026-12-01"),
            ("createdate", "2027-01-12T01:00:00Z"),
            (CURRENT_STAGE_ENTERED, "2027-01-12T01:00:00Z"),
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .into(),
        ..Default::default()
    };
    let big = DealCompanies {
        companies: vec!["700".into()],
        many: true,
        ..Default::default()
    };
    let all = HashMap::from([(DEAL.to_string(), contract(RUNNING))]);
    let (cal, day) = (BusinessCalendar::default(), date("2027-01-20").unwrap());
    let many = |r: &[FlowRecord]| judge(&n("51,52"), &all, |_| Some(&big), r, &stages(), &cal, day);
    let text = "続きの契約が無いかを確かめる";
    check(
        "10 多い会社・2 件",
        many(&[fr("51"), fr("52")]),
        &close,
        &two,
        false,
        text,
    );
    check(
        "11 多い会社・片方",
        many(&[fr("51")]),
        &book,
        &[],
        false,
        "番号 52 の取引",
    );

    // 続きの契約 (20〜30)
    let on = |d: Vec<CompanyDeal>| run(&approved(0), d);
    let next = |kind: &str, start: &str| booking("60", kind, CHECKING, start, "2027-01-15");
    let feb = || next("継続契約", "2027-02-01");
    let one = ["51"];
    check("20 継続契約", on(vec![a(), feb()]), &[], &one, true, "");
    for (name, kind) in [("21 新規契約", "新規契約"), ("22 種別が空", "")] {
        let d = vec![a(), next(kind, "2027-02-01")];
        check(name, on(d), &close, &one, false, text);
    }
    // 別の契約と同じ期間なので、どちらのキャンセルかも決まらない
    let d = vec![site_b(), a(), feb()];
    check(
        "23 別の契約の続きかもしれない",
        on(d),
        &book,
        &[],
        false,
        WHICH,
    );
    let place = |id: &str, start: &str, end: &str| CompanyDeal {
        contract_start: date(start),
        contract_end: date(end),
        created_ms: at("2027-01-16").timestamp_millis(),
        id: id.into(),
        ..site_b()
    };
    let own_place = || place("9500", "2027-02-01", "2027-07-31");
    let again = || next("再契約", "2027-02-01");
    let d = vec![a(), again(), own_place()];
    check(
        "24 続きが新しい納品管理にある",
        on(d),
        &close,
        &one,
        false,
        MOVED,
    );
    // レビューの B (まれ。今回は直していない): 元の計上を続きと取り違える
    let first = || booking("60", "再契約", CHECKING, "2026-12-01", "2027-01-06");
    let d = vec![first(), c("51", "2027-02-01", "2027-01-12")];
    check("25 元の計上が申し出の後", on(d), &[], &one, true, "");
    check(
        "26 25 で全部キャンセル",
        on(vec![first(), a()]),
        &close,
        &one,
        false,
        text,
    );
    let d = vec![a(), next("継続契約", "2027-06-01")];
    check("27 次の期間の続き", on(d), &[], &one, true, "");
    let c28 = run(&[request(0, "2027-01-05")], vec![a(), feb()]);
    check("28 承認前", c28, &[CancelManager], &[], true, "");
    let c29 = run(&n("51,99"), vec![a(), feb()]);
    check(
        "29 番号 1 件が見つからない",
        c29,
        &book,
        &[],
        false,
        "番号 99 の取引",
    );
    let off = CompanyDeal {
        stage: BOOKED.into(),
        ..feb()
    };
    let d = vec![a(), off];
    check(
        "30 続きの計上もキャンセル",
        on(d),
        &close,
        &["51", "60"],
        false,
        "",
    );

    // 別の納品管理はあるが、続きの分と言い切れない: 開始日が違う・空・この取引と同じ・同じ日の計上がほかにもある
    let maybe = "続きの契約の納品管理があるかを確かめる";
    let no_start = CompanyDeal {
        contract_start: None,
        ..own_place()
    };
    let site_c = |start: &str| booking("61", "新規契約", CHECKING, start, "2027-01-15");
    for (name, d) in [
        (
            "開始日が違う",
            vec![a(), feb(), place("9500", "2027-02-15", "2027-08-14")],
        ),
        (
            "計上の無い離れた契約",
            vec![a(), feb(), place("9500", "2027-09-01", "2028-02-29")],
        ),
        ("開始日が空", vec![a(), feb(), no_start]),
        (
            "この取引と同じ日",
            vec![
                a(),
                next("継続契約", "2026-12-01"),
                place("9500", "2026-12-01", "2027-05-31"),
            ],
        ),
        (
            "同じ日の計上がほかにも",
            vec![a(), feb(), site_c("2027-02-01"), own_place()],
        ),
    ] {
        check(name, on(d), &close, &one, false, maybe);
    }
    // 別の拠点の新しい契約と分かる取引だけなら、この取引で続いている
    let d = vec![
        a(),
        feb(),
        site_c("2027-09-01"),
        place("9500", "2027-09-01", "2028-02-29"),
    ];
    check("別の拠点の新しい契約", on(d), &[], &one, true, "");
    // 人が「閉じない」と入れていれば、今までどおり戻る
    let mut own = approved(0);
    own.push(rec(CANCEL_KEPT, "この取引で続ける", "2027-01-18"));
    let c = run(&own, vec![a(), again(), own_place()]);
    check("閉じないと入れた", c, &[], &one, true, "");
}

/// PR #890 のレビュー A2: 次の期間の分だけのキャンセルなら、今の契約が満了するまで、ふだんの行を止めない
#[test]
fn 次の期間だけのキャンセルなら満了の日まで行を止めない() {
    let on = |own: &[FlowRecordValue], deals: Vec<CompanyDeal>, day: &str| {
        let near = company(deals);
        let all = HashMap::from([(DEAL.to_string(), contract(RUNNING))]);
        let cal = BusinessCalendar::default();
        let day = date(day).unwrap();
        judge(own, &all, |_| Some(&near), &[], &stages(), &cal, day)
    };
    let c = |id: &str, start: &str| booking(id, "キャンセル", BOOKED, start, "2027-01-12");
    let again = || booking("60", "継続契約", CHECKING, "2027-06-01", "2027-01-15");
    let place = || CompanyDeal {
        contract_start: date("2027-06-01"),
        contract_end: date("2027-11-30"),
        created_ms: at("2027-01-16").timestamp_millis(),
        id: "9500".into(),
        ..site_b()
    };
    let own = approved(0);
    let next = || c("51", "2027-06-01");
    for (name, deals) in [
        (
            "計上し直して、次の納品管理もある",
            vec![next(), again(), place()],
        ),
        ("計上し直しが無い", vec![next()]),
    ] {
        for (day, hold) in [
            ("2027-01-20", false),
            ("2027-05-31", false),
            ("2027-06-01", true),
        ] {
            let c = on(&own, deals.clone(), day);
            // 閉じる行は、今までどおり満了の日から
            assert_eq!(steps(&c), [CancelClose], "{name} {day}");
            assert_eq!(start(&c, CancelClose), date("2027-05-31").unwrap());
            assert_eq!(c.hold.contains(DEAL), hold, "{name} {day}");
            assert!(c.kept.is_empty(), "{name} {day}");
        }
    }
    // 今の期間もやめる・どちらの分かまだ分からない・番号が見つからないときは止める
    let mut missing = approved(0);
    missing.push(rec(CANCEL_BOOKING, "51,99", "2027-01-13"));
    for (name, own, deals) in [
        (
            "今の期間と次の期間",
            &own,
            vec![c("50", "2027-02-01"), next(), again(), place()],
        ),
        ("計上がまだ", &own, vec![]),
        ("番号が見つからない", &missing, vec![next()]),
    ] {
        assert!(on(own, deals, "2027-01-20").hold.contains(DEAL), "{name}");
    }
    // この取引のまま次の期間を続けるなら、今までどおり戻る
    let c = on(&own, vec![next(), again()], "2027-01-20");
    assert!(c.kept.contains(DEAL) && c.hold.is_empty() && steps(&c).is_empty());
}
