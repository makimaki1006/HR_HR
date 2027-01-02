//! 初回 MTG の担当と日時を、商談の取引と納品管理の取引でそろえる試験。会議・予定・案内が 2 回出ないことを見る。値はすべて架空。

use super::create::NewKind;
use super::first_dates;
use super::first_mtg::{advance, carry, choose, resume_all, view};
use super::gate::Out;
use super::handover_tests::{kit, Kit, BOSS, DEAL};
use super::store;
use crate::flow::actions::FlowActionState as S;
use crate::flow::records::{self, Who, FIRST_MTG_AT, FIRST_MTG_DATE};

/// 納品管理の取引
const MATE: &str = "7100";
const AT: &str = "2099-01-06T14:00";
const LATER: &str = "2099-01-07T10:00";

fn who() -> Who {
    Who {
        email: BOSS.into(),
        account_id: "a".into(),
        session_id: "s".into(),
    }
}

async fn make(k: &Kit) {
    let r = store::add_made(&k.audit, MATE, DEAL, NewKind::Delivery, BOSS).await;
    assert!(r.unwrap());
}

/// 選んで、続きを動かす
async fn pick(k: &Kit, deal: &str, at: &str) {
    choose(&k.gate, deal, "501", at, &who()).await.unwrap();
    advance(&k.gate, deal, BOSS).await.unwrap();
}

/// 両方の取引で「続きを動かす」を押し、見張り役の周回も 2 回来る
async fn push(k: &Kit) {
    k.wait();
    for deal in [DEAL, MATE] {
        advance(&k.gate, deal, BOSS).await.unwrap();
    }
    resume_all(&k.gate).await;
    resume_all(&k.gate).await;
}

/// 両方の取引の、枠の中の担当と日時の記録
async fn both(k: &Kit) -> Vec<(String, String, String)> {
    let s = store::load(&k.audit).await.unwrap();
    let mut out = vec![];
    for id in [DEAL, MATE] {
        let d = s.deals.iter().find(|d| d.id == id).unwrap();
        let r = records::of_deal(&k.audit, id).await.unwrap();
        let of = |kind: &str| {
            (r.iter().find(|r| r.kind == kind)).map_or_else(String::new, |r| r.value.clone())
        };
        let cs = d.values.get("consultant").cloned().flatten();
        out.push((cs.unwrap_or_default(), of(FIRST_MTG_AT), of(FIRST_MTG_DATE)));
    }
    out
}

fn same(at: &str) -> Vec<(String, String, String)> {
    vec![("501".into(), at.into(), at[..10].into()); 2]
}

#[tokio::test(flavor = "multi_thread")]
async fn 選んだ後に納品管理の取引を作ると_担当と日時だけが移り_会議も案内も増えない() {
    let k = kit("602").await;
    pick(&k, DEAL, AT).await;
    assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));

    make(&k).await;
    carry(&k.gate, DEAL, &who()).await.unwrap();
    assert_eq!(both(&k).await, same(AT));
    push(&k).await;
    // 納品管理の取引の側で、同じ組を選び直しても増えない
    pick(&k, MATE, AT).await;
    push(&k).await;
    assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));

    // 決める所は元の取引の 1 つだけ。納品管理の取引には、段も選ぶ欄も出さない
    let p = view(&k.gate, MATE).await.unwrap();
    assert!(p.steps.is_empty() && !p.can_run() && p.message.contains("元の商談の取引"));
    let look: first_dates::Look = std::sync::Arc::new(|_, _, _| panic!("予定を読まない"));
    let v = first_dates::view(&k.gate, MATE, &look, None).await.unwrap();
    assert!(v.step == first_dates::FlowPracticeDatesStep::None);
}

#[tokio::test(flavor = "multi_thread")]
async fn 納品管理の取引を先に作っても_選んだ時点で両方にそろう() {
    let k = kit("602").await;
    make(&k).await;
    carry(&k.gate, DEAL, &who()).await.unwrap();
    assert_eq!(
        both(&k).await,
        vec![Default::default(); 2],
        "まだ何も決まっていない"
    );

    pick(&k, DEAL, AT).await;
    assert_eq!(both(&k).await, same(AT));
    push(&k).await;
    assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));

    // 納品管理の取引の側で日時を変えても、両方が変わり、日時変更の案内は 1 通だけ
    pick(&k, MATE, LATER).await;
    assert_eq!(both(&k).await, same(LATER));
    push(&k).await;
    assert_eq!((k.did(), k.sent()), ((0, 2), (2, 2)));
}

#[tokio::test(flavor = "multi_thread")]
async fn 写す前に止まっても_周回で写り_送り直さない() {
    let k = kit("602").await;
    pick(&k, DEAL, AT).await;
    make(&k).await;
    push(&k).await;
    assert_eq!(both(&k).await, same(AT));
    assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));
}

/// 案内を送れたか分からないまま取引を作っても、移した先からもう 1 通は出ない
#[tokio::test(flavor = "multi_thread")]
async fn 送れたか分からないまま移しても_2通目を送らない() {
    let k = kit("602").await;
    *k.answer.lock().unwrap() = Some(Out::Unknown("返事なし".into()));
    choose(&k.gate, DEAL, "501", AT, &who()).await.unwrap();
    // 予定とメールの口は同じ返事をする。予定で止まるので、結果を入れてメールまで進める
    advance(&k.gate, DEAL, BOSS).await.unwrap();
    let before = (k.did(), k.sent());
    *k.answer.lock().unwrap() = None;
    make(&k).await;
    carry(&k.gate, DEAL, &who()).await.unwrap();
    push(&k).await;
    assert_eq!((k.did(), k.sent()), before);
    for deal in [DEAL, MATE] {
        assert!(choose(&k.gate, deal, "501", LATER, &who()).await.is_err());
    }
    assert_eq!(both(&k).await, same(AT));
}

#[tokio::test(flavor = "multi_thread")]
async fn 納品管理の取引だけ日時が変わったら_案内を送らず_周回で戻さない() {
    let k = kit("602").await;
    k.hs.lock().unwrap().customer = "stranger@example.com";
    pick(&k, DEAL, AT).await;
    make(&k).await;
    carry(&k.gate, DEAL, &who()).await.unwrap();
    k.hs.lock().unwrap().customer = super::handover_tests::CUSTOMER;
    let save = records::save(&k.audit, MATE, FIRST_MTG_AT, "", LATER, None, &who()).await;
    save.unwrap();
    push(&k).await;
    let p = view(&k.gate, DEAL).await.unwrap();
    assert!(!p.can_run() && p.message.contains("選び直して"), "{p:?}");
    assert_eq!(k.sent(), (1, 0));
    assert_eq!(both(&k).await[1].1, LATER);
    // 選び直すとそろい、1 通だけ出る
    pick(&k, DEAL, AT).await;
    push(&k).await;
    assert_eq!(both(&k).await, same(AT));
    assert_eq!(k.sent(), (1, 1));
    let p = view(&k.gate, DEAL).await.unwrap();
    assert!(p.steps.iter().all(|s| s.state == Some(S::Done)));
}
