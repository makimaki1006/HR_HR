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

fn run_with(own: &[FlowRecordValue], stage: &str, near: Option<DealCompanies>) -> Cancel {
    let deals = HashMap::from([(DEAL.to_string(), contract(stage))]);
    let cal = BusinessCalendar::default();
    judge(own, &deals, |_| near.as_ref(), &[], Some("9999"), &cal)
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
}

#[test]
fn 契約し直したら閉じる行を出さず止めた行を戻し_別の新しい計上なら確かめる文を添える() {
    let own = approved(50_000);
    let mut own = own;
    own.push(answer(CANCEL_OK_HEAD, "approve", 50_000, "2027-01-06"));
    let cancel = || booking("51", "キャンセル", BOOKED, "2026-12-01", "2027-01-12");
    for again in [
        booking("71", "再契約", "53282376", "2027-02-01", "2027-01-15"),
        booking("71", "", "53282376", "2026-12-01", "2027-01-15"),
    ] {
        let c = run(&own, vec![cancel(), again]);
        // 返金は済んでいないので残る
        assert_eq!(steps(&c), [CancelRefund]);
        assert!(c.hold.is_empty());
    }
    // 別の拠点の契約の続きは、この契約の続きとみなさない
    let branch = CompanyDeal {
        pipeline: DELIVERY[0].into(),
        contract_end: date("2027-01-31"),
        ..booking("80", "", RUNNING, "2026-11-01", "2026-10-20")
    };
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
        None,
        &cal,
    );
    assert_eq!(steps(&c), [CancelBook]);
    assert!(c.notes["51"].contains("元の契約が見つかりません。会社の結び付きを確かめる"));
    // 取引の多い会社は全部を読まないので、計上のキャンセルだけを会社の番号で照らす
    let big = |c: &str| DealCompanies {
        companies: vec![c.into()],
        many: true,
        ..Default::default()
    };
    let (mine, other) = (big("700"), big("800"));
    let of = |id: &str| Some(if id == "52" { &other } else { &mine });
    let c = judge(&own, &deals, of, &rows, None, &cal);
    assert_eq!(steps(&c), [CancelClose]);
    assert!(c.approved.contains_key("51") && !c.approved.contains_key("52"));
    assert!(c.notes["51"].contains("入れ直しは要りません"));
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
        None,
        &BusinessCalendar::default(),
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
