//! 求人チェックの「やり取りからの直し方」の見せる範囲 (D281)。人・会社・文は作り物。
use super::*;
use crate::handlers::job_copy_live::deal_access::PromiseScope;

fn sheet(rows: &[[&str; 12]]) -> Vec<Vec<String>> {
    let mut v = vec![HEADER.iter().map(|s| s.to_string()).collect::<Vec<_>>()];
    v.extend(
        rows.iter()
            .map(|r| r.iter().map(|s| s.to_string()).collect()),
    );
    v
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

/// シートに書く列には、引用と要約の文が入らない（日付と種類だけ）。
#[test]
fn sheet_columns_carry_no_quotes_or_summaries() {
    let basis = vec![Basis {
        deals: vec!["D1".into()],
        date: "2030-01-05".into(),
        label: "メール（顧客から届いた）".into(),
        quote: "年間休日は作り物の百二十日".into(),
    }];
    let related = vec![RelatedItem {
        deals: vec!["D1".into()],
        date: "2030-01-04".into(),
        kind: "電話".into(),
        line: "作り物の要約の文".into(),
    }];
    let (b, r) = (basis_text(&basis), related_json(&related));
    assert_eq!(b, "2030-01-05 メール（顧客から届いた）");
    assert!(!b.contains("作り物") && !r.contains("作り物"), "{b} {r}");
    assert_eq!(
        serde_json::from_str::<Value>(&r).unwrap(),
        json!([{"date": "2030-01-04", "kind": "電話"}])
    );
}

/// 前の形の行（引用・件名・要約つき）は読めて、書き直すと日付と種類だけになる。
#[test]
fn old_rows_are_read_and_rewritten_without_text() {
    let deals = vec!["D1".to_string()];
    let b = parse_basis(
        "2030-01-05 メール（顧客から届いた・件名「作り物の件名」）「作り物の引用」\n2030-01-03 電話（要約）「作り物の要約」",
        &deals,
    );
    assert_eq!(b.len(), 2);
    assert_eq!(b[0].label, "メール（顧客から届いた）");
    assert_eq!(b[0].quote, "作り物の引用");
    assert_eq!(b[1].quote, "作り物の要約");
    assert!(!basis_text(&b).contains("作り物"));
    let r = parse_related(
        r#"[{"date":"2030-01-04","kind":"電話","line":"作り物の要約の文"}]"#,
        &deals,
    );
    assert_eq!(r[0].line, "作り物の要約の文");
    assert!(!related_json(&r).contains("作り物"));
    // 新しい形はそのまま読める（引用なし）
    let b = parse_basis("2030-01-05 電話（要約）", &deals);
    assert_eq!(
        (b[0].label.as_str(), b[0].quote.as_str()),
        ("電話（要約）", "")
    );
}

/// アプリの口: 担当（その取引を見られる人）と管理者には引用と要約、ほかの人には日付と種類だけ。
/// 確度・直し方・正しい値は、だれにでも返す。
#[test]
fn quotes_and_summaries_only_for_owners_and_admins() {
    let v = sheet(&[[
        "HRハッカー",
        "L1",
        "年間休日の食い違い",
        "作り物の指摘",
        "D1",
        "確定",
        "年間休日をそろえる",
        "年間休日 120 日",
        "2030-01-05 メール（顧客から届いた）",
        r#"[{"date":"2030-01-04","kind":"電話"}]"#,
        "2030-01-05",
        "2030-01-06 09:00",
    ]]);
    let mut held = HashMap::new();
    held.insert(
        key(),
        Detail {
            finding: "作り物の指摘".into(),
            basis: vec![Basis {
                deals: vec!["D1".into()],
                date: "2030-01-05".into(),
                label: "メール（顧客から届いた）".into(),
                quote: "作り物の引用".into(),
            }],
            related: vec![RelatedItem {
                deals: vec!["D1".into()],
                date: "2030-01-04".into(),
                kind: "電話".into(),
                line: "作り物の要約".into(),
            }],
        },
    );
    let hints = hints_from(&v, &held);
    let base = hints.get(&key()).unwrap().clone();
    for (scope, shown) in [
        (PromiseScope::All, true),
        (only(&["D1"]), true),
        (only(&["D2"]), false),
        (PromiseScope::default(), false),
    ] {
        let mut h = base.clone();
        gate_hint(&mut h, &scope);
        let text = h.to_string();
        assert!(h.get("_basis").is_none() && h.get("_related").is_none());
        assert_eq!(text.contains("作り物の引用"), shown, "{scope:?} {text}");
        assert_eq!(text.contains("作り物の要約"), shown, "{scope:?} {text}");
        assert_eq!(h["text_hidden"], !shown);
        assert_eq!(h["how"], "年間休日をそろえる");
        assert_eq!(h["value"], "年間休日 120 日");
        assert_eq!(
            h["basis"][0]
                .as_str()
                .unwrap()
                .starts_with("2030-01-05 メール"),
            true
        );
        assert_eq!(h["related"][0]["date"], "2030-01-04");
    }
    // プロセスに無い前の形の行（シートに引用が残っている）も、ほかの人には出さない
    let old = sheet(&[[
        "HRハッカー",
        "L1",
        "年間休日の食い違い",
        "作り物の指摘",
        "D1,D2",
        "確定",
        "年間休日をそろえる",
        "",
        "2030-01-05 電話（要約）「作り物の古い引用」",
        r#"[{"date":"2030-01-04","kind":"電話","line":"作り物の古い要約"}]"#,
        "2030-01-05",
        "2030-01-06 09:00",
    ]]);
    let base = hints_from(&old, &HashMap::new()).remove(&key()).unwrap();
    let mut h = base.clone();
    gate_hint(&mut h, &only(&["D1"]));
    assert!(
        !h.to_string().contains("作り物の古い"),
        "取引が 2 つなら両方を見られる人だけ"
    );
    let mut h = base;
    gate_hint(&mut h, &only(&["D1", "D2"]));
    assert!(h.to_string().contains("作り物の古い引用"));
    assert!(h.to_string().contains("作り物の古い要約"));
}
