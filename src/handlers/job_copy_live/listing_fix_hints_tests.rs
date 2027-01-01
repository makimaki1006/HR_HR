//! 求人チェックの「やり取りからの直し方」の見せる範囲 (D281)。人・会社・文は作り物。
use super::*;
use crate::handlers::job_copy_live::deal_access::PromiseScope;

fn sheet(deals: &str) -> Vec<Vec<String>> {
    let row = [
        "HRハッカー",
        "L1",
        "年間休日の食い違い",
        "作り物の指摘",
        deals,
        "確定",
        "年間休日をそろえる",
        "年間休日 120 日",
        "2030-01-05 メール（顧客から届いた・件名「作り物の件名」）「作り物の引用」\n2030-01-03 電話（要約）「作り物の要約の引用」",
        r#"[{"date":"2030-01-04","kind":"電話","line":"作り物の要約の文"}]"#,
        "2030-01-05",
        "2030-01-06 09:00",
    ];
    vec![
        HEADER.iter().map(|s| s.to_string()).collect(),
        row.iter().map(|s| s.to_string()).collect(),
    ]
}

fn only(deals: &[&str]) -> PromiseScope {
    PromiseScope::Deals(deals.iter().map(|s| s.to_string()).collect())
}

fn key() -> Key {
    (
        "HRハッカー".into(),
        "L1".into(),
        "年間休日の食い違い".into(),
    )
}

/// 根拠の行から、日付と種類だけを残す（引用と件名を外す）。
#[test]
fn basis_head_keeps_date_and_kind_only() {
    assert_eq!(
        basis_head("2030-01-05 メール（顧客から届いた・件名「作り物の件名」）「作り物の引用」"),
        "2030-01-05 メール（顧客から届いた）"
    );
    assert_eq!(
        basis_head("2030-01-03 電話（要約）「作り物」"),
        "2030-01-03 電話（要約）"
    );
    assert_eq!(
        basis_head("2030-01-03 電話（要約）"),
        "2030-01-03 電話（要約）"
    );
}

/// シートの引用と要約は、その行の取引を見られる人（担当と管理者）にだけ返す。ほかの人と、担当を決められないときは、
/// 日付と種類だけ。確度・直し方・正しい値はだれにでも返す。内側の項目は必ず消す。
#[test]
fn quotes_and_summaries_only_for_owners_and_admins() {
    let base = hints_from(&sheet("D1")).remove(&key()).unwrap();
    for (scope, shown) in [
        (PromiseScope::All, true),
        (only(&["D1"]), true),
        (only(&["D2"]), false),
        (PromiseScope::default(), false),
    ] {
        let mut h = base.clone();
        gate_hint(&mut h, &scope);
        let text = h.to_string();
        for k in ["_deals", "_basis", "_related"] {
            assert!(h.get(k).is_none(), "{k}");
        }
        for word in ["作り物の引用", "作り物の件名", "作り物の要約"] {
            assert_eq!(text.contains(word), shown, "{scope:?} {word} {text}");
        }
        assert_eq!(h["text_hidden"], !shown);
        assert_eq!(h["how"], "年間休日をそろえる");
        assert_eq!(h["value"], "年間休日 120 日");
        assert_eq!(h["confidence"], "確定");
        assert_eq!(h["basis"].as_array().unwrap().len(), 2);
        assert_eq!(h["related"][0]["date"], "2030-01-04");
    }
}

/// 取引が 2 つの行は、両方を見られる人だけが文を見られる（シートの行はどの取引のやり取りかを持たない）。
#[test]
fn rows_with_two_deals_need_both() {
    let base = hints_from(&sheet("D1,D2")).remove(&key()).unwrap();
    let mut h = base.clone();
    gate_hint(&mut h, &only(&["D1"]));
    for word in ["作り物の引用", "作り物の件名", "作り物の要約"] {
        assert!(!h.to_string().contains(word), "{word}");
    }
    let mut h = base;
    gate_hint(&mut h, &only(&["D1", "D2"]));
    assert!(h.to_string().contains("作り物の引用"));
    assert!(h.to_string().contains("作り物の要約の文"));
}
