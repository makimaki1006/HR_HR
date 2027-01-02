//! 経理のシートの表から、照らし・未入金・催促の案まで通す。値はすべて架空。

use std::future::Future;
use std::pin::Pin;

use super::*;
use crate::crm::talk_review::slack_bot::Table;

struct Sheet(Vec<(&'static str, Table)>);
impl SheetSource for Sheet {
    fn table<'a>(
        &'a self,
        tab: &'a str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Table>> + Send + 'a>> {
        Box::pin(async move {
            self.0
                .iter()
                .find(|(n, _)| *n == tab)
                .map(|(_, t)| t.clone())
                .ok_or_else(|| anyhow::anyhow!("無い"))
        })
    }
}

fn table(head: &[&str], rows: &[&[&str]]) -> Table {
    let v = |r: &[&str]| r.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    (v(head), rows.iter().map(|r| v(r)).collect())
}

/// 期日はどれも 2026-11-30 (請求日 10/31 の翌月末)
fn sheet(deposits: &[&[&str]], lines: &[&[&str]], results: &[&[&str]]) -> Sheet {
    Sheet(vec![
        (
            "入金データ",
            table(
                &["入金ID", "入金日", "入金額", "摘要(原文)", "請求書番号"],
                deposits,
            ),
        ),
        (
            "入金明細(連携)",
            table(
                &["明細ID", "取引日", "金額", "取引内容", "仕訳化ステータス"],
                lines,
            ),
        ),
        (
            "HubSpot債権",
            table(
                &[
                    "取引ID",
                    "会社名",
                    "会社名カナ",
                    "請求金額",
                    "請求書番号",
                    "請求日",
                    "ステージ",
                ],
                &[
                    &[
                        "1",
                        "株式会社ハナミチ",
                        "ハナミチ",
                        "70000",
                        "A-1001",
                        "2026-10-31",
                        "着金待ち",
                    ],
                    &[
                        "2",
                        "株式会社テストソラ",
                        "テストソラ",
                        "110000",
                        "A-1002",
                        "2026/10/31",
                        "未入金",
                    ],
                    &[
                        "3",
                        "株式会社スミ",
                        "スミコウギヨウ",
                        "50000",
                        "A-1003",
                        "2026/10/31",
                        "着金済み",
                    ],
                ],
            ),
        ),
        (
            "突合結果",
            table(&["入金ID", "確認ステータス", "HubSpot取引ID"], results),
        ),
    ])
}

async fn run(s: Sheet) -> Vec<FlowDraft> {
    let open = [("1", "着金待ち"), ("2", "未入金")];
    run_with(s, Some(&open)).await
}

fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

/// `stages` は HubSpot の今のステージ (None なら読めなかった)
async fn run_with(s: Sheet, stages: Option<&[(&str, &str)]>) -> Vec<FlowDraft> {
    let settings = BillingSettings {
        issuer: "架空の発行元".into(),
        ..Default::default()
    };
    let data = source::read_payments(&s, &settings).await.unwrap();
    let mut m = work(
        data,
        "2026-12-14".parse().unwrap(),
        &BusinessCalendar::default(),
        &settings,
        &MatchSettings::default(),
        later(),
    )
    .unwrap();
    let stages = stages.map(|s| {
        s.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    });
    let dropped = confirm(&mut m.notices, stages.as_ref());
    drafts(&m, dropped)
}

fn reminded(d: &[FlowDraft]) -> Vec<&str> {
    d.iter()
        .filter_map(|d| d.id.strip_prefix("remind-"))
        .collect()
}

/// 銀行の明細を 9/1〜12/11 まで読めていることを示す、仕訳の済んだ行
const READ: [&[&str]; 2] = [
    &["r1", "2026/09/01", "1", "利息", "registered"],
    &["r2", "2026/12/11", "1", "利息", "registered"],
];

/// 処理済みの古い入金
const OLD: &[&str] = &["old", "2026-09-01", "1000", "処理済み", ""];
const OLD_DONE: &[&str] = &["old", "実行済", "900"];

#[tokio::test]
async fn 払っていない会社だけに催促の案が出る() {
    let d = run(sheet(
        &[
            OLD,
            &["d1", "2026/12/10", "110,000", "振込 カ）テストソラ", ""],
        ],
        &READ,
        &[OLD_DONE],
    ))
    .await;
    assert_eq!(reminded(&d), ["1"]);
    let m = d.iter().find(|d| d.id == "remind-1").unwrap();
    assert!(m.body_text.as_ref().unwrap().contains("70,000"));
    // 送る動きは無く、担当と管理者だけに見せる
    assert!(m.would_send.is_empty() && m.switch.is_none());
    assert!(d.iter().all(|d| d.audience == FlowAudience::Owner));
}

#[tokio::test]
async fn 仕訳前の明細に入金があれば催促しない() {
    let d = run(sheet(
        &[OLD],
        &[
            &["9", "2026/12/10", "70000", "振込 カ）ハナミチ", "none"],
            &[
                "8",
                "2026/12/10",
                "70000",
                "振込 カ）ハナミチ",
                "registered",
            ],
            &["7", "2026/12/11", "110000", "振込 カ）テストソラ", "none"],
        ],
        &[OLD_DONE],
    ))
    .await;
    assert!(reminded(&d).is_empty());
    assert!(!d.iter().any(|d| d.id == "hold"), "2 件とも入金済み");
}

#[tokio::test]
async fn 実行済みの請求はシートの同期が遅れていても催促しない() {
    let d = run(sheet(
        &[OLD, &["d1", "2026/12/10", "70000", "振込 カ）ハナミチ", ""]],
        &READ,
        &[OLD_DONE, &["d1", "実行済", "1"]],
    ))
    .await;
    assert_eq!(reminded(&d), ["2"]);
}

#[tokio::test]
async fn 入金が無いと言い切れなければ確かめる側に出す() {
    let sora = &["d1", "2026/12/10", "110,000", "振込 カ）テストソラ", ""][..];
    let cases: Vec<(&str, Vec<&[&str]>, Vec<&[&str]>)> = vec![
        (
            "日付が読めない入金がある",
            vec![OLD, &["d1", "12月ごろ", "70000", "振込", ""]],
            READ.to_vec(),
        ),
        (
            "ID が空の入金がある",
            vec![OLD, &["", "2026/12/10", "70000", "振込 カ）ハナミチ", ""]],
            READ.to_vec(),
        ),
        (
            "ID が空の明細がある",
            vec![OLD],
            [
                READ.to_vec(),
                vec![&["", "2026/12/10", "70000", "振込 カ）ハナミチ", "none"]],
            ]
            .concat(),
        ),
        // 仕訳の済んだ入金が期日の後にあっても、銀行の明細を読めたことにはしない
        ("明細を貼っていない", vec![OLD, sora], vec![]),
        (
            "明細が期日まで",
            vec![OLD, sora],
            vec![READ[0], &["r3", "2026/11/30", "1", "利息", "registered"]],
        ),
        (
            "明細が請求した月より後から",
            vec![sora],
            vec![&["r3", "2026/12/01", "1", "利息", "registered"], READ[1]],
        ),
    ];
    for (name, deposits, lines) in cases {
        let d = run(sheet(&deposits, &lines, &[OLD_DONE])).await;
        assert!(reminded(&d).is_empty(), "{name}");
        assert!(d.iter().any(|d| d.id == "hold"), "{name}");
    }
    // 全部空の行は数えない
    let d = run(sheet(
        &[OLD, &["", "", "", "", ""]],
        &[READ[0], READ[1], &["", "", "", "", ""]],
        &[OLD_DONE],
    ))
    .await;
    assert_eq!(reminded(&d).len(), 2);
}

/// シートのステージは、同期が止まっていると古い。催促の案は HubSpot の今のステージで確かめる
#[tokio::test]
async fn hubspotで着金済みなら外し_読めなければ確かめる側に出す() {
    let s = || sheet(&[OLD], &READ, &[OLD_DONE]);
    let d = run_with(s(), Some(&[("1", "着金済み"), ("2", "着金待ち")])).await;
    assert_eq!(reminded(&d), ["2"]);
    assert!(d[0].warnings.iter().any(|w| w.contains("1 件を外しました")));
    assert!(!d.iter().any(|d| d.id == "hold"));
    // 1 件だけ読めなかった・全部読めなかった
    let d = run_with(s(), Some(&[("2", "着金待ち")])).await;
    assert_eq!(reminded(&d), ["2"]);
    assert!(d.iter().any(|d| d.id == "hold"));
    assert!(reminded(&run_with(s(), None).await).is_empty());
}

/// 経理が「確かめた」とした請求には、シートの照らしにかかわらず催促の文を出さない (D188)
#[test]
fn 確かめた請求は催促せず_入金を確かめる側に回す() {
    let notice = |id: &str| OverdueNotice {
        deal_id: id.into(),
        company: "株式会社ハナミチ".into(),
        invoice_no: None,
        amount: 70000,
        paid: 0,
        remaining: 70000,
        due_on: "2026-11-30".parse().unwrap(),
        effective_due_on: "2026-11-30".parse().unwrap(),
        billing_month: "2026-10".into(),
        overdue_business_days: 10,
        action: OverdueAction::Reminder,
        reminder_text: Some("架空の文".into()),
        hold_reasons: vec![],
        warnings: vec![],
    };
    let run = |paid: Option<&BTreeSet<String>>| {
        let mut list = [notice("1"), notice("2")];
        hold_paid(&mut list, paid);
        list.map(|n| {
            (
                n.action == OverdueAction::Reminder,
                n.reminder_text.is_some(),
            )
        })
    };
    let paid = BTreeSet::from(["1".to_string()]);
    assert_eq!(run(Some(&paid)), [(false, false), (true, true)]);
    // 印を読めなければ、どれにも出さない
    assert_eq!(run(None), [(false, false); 2]);
}

#[tokio::test]
async fn 見出しが無ければ断る() {
    let mut s = sheet(&[], &[], &[]);
    s.0[0].1 .0[1] = "日付".into();
    let e = source::read_payments(&s, &BillingSettings::default())
        .await
        .unwrap_err();
    assert!(e.contains("入金日"), "{e}");
}

#[test]
fn 債権のタブが0行なら読めていないとし_シートの注意は渡す() {
    let settings = BillingSettings::default();
    let overdue = |rows: usize| {
        let data = source::PaymentData {
            receivable_rows: rows,
            warnings: vec!["読めない請求が 1 件".into()],
            ..Default::default()
        };
        let m = work(
            data,
            "2026-12-14".parse().unwrap(),
            &BusinessCalendar::default(),
            &settings,
            &MatchSettings::default(),
            later(),
        )
        .unwrap();
        to_overdue(m, 2)
    };
    assert!(overdue(0).is_err_and(|e| e.0.contains("0 行")));
    let ok = overdue(3).unwrap_or_else(|e| panic!("{}", e.0));
    assert!(ok.ready.is_empty());
    assert_eq!(ok.warnings.len(), 2, "{:?}", ok.warnings);
}

#[tokio::test]
async fn 照らしは同時に1つまでで_時間の上限で止まる() {
    static GATE: Semaphore = Semaphore::const_new(1);
    let limit = Duration::from_millis(400);
    // 上限まで終わらない計算
    let first = tokio::spawn(alone(&GATE, limit, limit, |until| {
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        None::<u8>
    }));
    while GATE.available_permits() > 0 {
        tokio::task::yield_now().await;
    }
    // 待つ人の要求が先に切れても、計算中は次が始まらない
    let short = alone(&GATE, Duration::from_millis(50), limit, |_| Some(1)).await;
    assert!(short.unwrap_err().contains("いまほかの照合中です"));
    first.abort();
    let started = Instant::now();
    assert_eq!(
        alone(&GATE, Duration::from_secs(5), limit, |_| Some(2)).await,
        Ok(2)
    );
    assert!(started.elapsed() > Duration::from_millis(100));
    let over = alone(&GATE, limit, Duration::ZERO, |until| {
        (Instant::now() < until).then_some(3)
    })
    .await;
    assert!(over.unwrap_err().contains("時間内に"));
}

/// 照らしが待ちきれない・順番が来ないときも、部品が待てる 40 秒のうちに理由が返り、印の欄を出せる
#[tokio::test(start_paused = true)]
async fn 照らしを待ちきれなければ理由にして先へ進む() {
    assert!(DRAFT_WAIT + MATCH_LIMIT < DRAFT_CHECK);
    assert!(DRAFT_CHECK + Duration::from_secs(10) < crate::flow::drafts::build::BUILD_LIMIT);
    let started = tokio::time::Instant::now();
    let never = std::future::pending::<Result<(), DraftError>>();
    let e = in_time(DRAFT_CHECK, never).await.unwrap_err();
    assert!(e.0.contains("照らさずに出しています"));
    assert_eq!(started.elapsed(), DRAFT_CHECK);
    assert_eq!(in_time(DRAFT_CHECK, async { Ok(1) }).await.ok(), Some(1));
}
