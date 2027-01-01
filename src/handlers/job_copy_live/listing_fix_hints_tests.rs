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

/// 根拠の行から、日付と種類だけを残す（引用と件名を外す）。件名や引用の中にかぎ括弧があっても、中身は 1 字も残さない。
#[test]
fn basis_head_keeps_date_and_kind_only() {
    for (line, want) in [
        (
            "2030-01-05 メール（顧客から届いた・件名「作り物の件名」）「作り物の引用」",
            "2030-01-05 メール（顧客から届いた）",
        ),
        ("2030-01-03 電話（要約）「作り物」", "2030-01-03 電話（要約）"),
        ("2030-01-03 電話（要約）", "2030-01-03 電話（要約）"),
        // 引用の中に「）「」がある
        (
            "2030-01-05 メール（弊社が送った・件名「作り物の件名」）「給与（月給）「25万円」にします」",
            "2030-01-05 メール（弊社が送った）",
        ),
        (
            "2030-01-03 MTG（要約）「休日（年間）「129日」」",
            "2030-01-03 MTG（要約）",
        ),
        // 件名の中にかぎ括弧・「」）「」がある
        (
            "2030-01-05 メール（顧客から届いた・件名「Re:「作り物」（急ぎ）「至急」」）「作り物の引用」",
            "2030-01-05 メール（顧客から届いた）",
        ),
        // 引用が途中で切れて終わりのかぎ括弧が無い・引用の後に字が続く
        (
            "2030-01-03 メモ（弊社のメモ）「作り物の引用の前半",
            "2030-01-03 メモ（弊社のメモ）",
        ),
        (
            "2030-01-03 メール（要約）「作り物」と作り物の人",
            "2030-01-03 メール（要約）",
        ),
    ] {
        assert_eq!(basis_head(line).as_deref(), Some(want), "{line}");
    }
}

/// 日付と決まった種類で始まらない行は、何も返さない。
#[test]
fn basis_head_drops_lines_of_other_shapes() {
    for line in [
        "",
        "引用の続きの行（作り物）「作り物」",
        "「作り物の引用」",
        "電話（要約）「作り物」",
        "2030/01/03 電話（要約）「作り物」",
        "2030-01-03電話（要約）「作り物」",
        "2030-01-03 作り物の会社（要約）「作り物」",
        "2030-01-03 電話（作り物の人）「作り物」",
        "2030-01-03 電話（要約）作り物の文「作り物」",
        "2030-01-03 作り物の文",
    ] {
        assert_eq!(basis_head(line), None, "{line}");
    }
}

/// AI の答え → シートに書く根拠 → 読み直し → 人に返す形、の全部を通しても、担当でない人に件名と引用が残らない。
#[test]
fn nested_quotes_do_not_leak_through_the_sheet() {
    let sources = [
        Source {
            id: "S1".into(),
            date: "2030-01-05".into(),
            label: "メール（顧客から届いた・件名「件名甲（急ぎ）「件名乙」」）".into(),
            text: "引用甲（月給）「引用乙」\nにします".into(),
        },
        Source {
            id: "S2".into(),
            date: "2030-01-03".into(),
            label: "電話（要約）".into(),
            text: "引用丙（年間）「引用丁」".into(),
        },
    ];
    let answer = json!({"confidence": "確定", "how": "", "value": "", "basis": [
        {"source": "S1", "quote": sources[0].text},
        {"source": "S2", "quote": sources[1].text},
    ]});
    let hint = check_answer("年間休日の食い違い", &answer, &sources);
    assert_eq!(hint.basis.len(), 2);
    let mut rows = sheet("D1");
    // 手で直された・前の形の行（引用が改行で分かれている）と、知らない形の関係するやり取りも混ぜる
    rows[1][8] = format!("{}\n引用の続き（戊）「引用戊」", basis_text(&hint));
    rows[1][9] = r#"[{"date":"2030-01-04 引用己","kind":"電話 引用庚","line":""},{"date":"2030-01-04","kind":"電話","line":"引用辛"}]"#.into();
    let base = hints_from(&rows).remove(&key()).unwrap();
    let mut h = base.clone();
    gate_hint(&mut h, &only(&["D2"]));
    assert_eq!(
        h["basis"],
        json!([
            "2030-01-05 メール（顧客から届いた）",
            "2030-01-03 電話（要約）"
        ])
    );
    assert_eq!(
        h["related"],
        json!([
            {"date": "", "kind": "", "line": ""},
            {"date": "2030-01-04", "kind": "電話", "line": ""},
        ])
    );
    assert_eq!(h["text_hidden"], true);
    for word in ["件名甲", "件名乙", "引用"] {
        assert!(!h.to_string().contains(word), "{word} {h}");
    }
    // 担当には全部返す
    let mut h = base;
    gate_hint(&mut h, &only(&["D1"]));
    for word in ["件名乙", "引用乙", "引用丁", "引用戊", "引用辛"] {
        assert!(h.to_string().contains(word), "{word}");
    }
}

/// シートの引用と要約は、その行の取引を見られる人（担当と管理者）にだけ返す。ほかの人と、担当を決められないときは、
/// 日付と種類だけで、直し方と正しい値は「担当に確かめる」に替える。指摘・確度はだれにでも返す。内側の項目は必ず消す。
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
        assert_eq!(
            h["how"],
            if shown {
                "年間休日をそろえる"
            } else {
                "担当に確かめる"
            }
        );
        assert_eq!(h["detail"], "作り物の指摘");
        assert_eq!(
            h["value"],
            if shown {
                "年間休日 120 日"
            } else {
                "担当に確かめる"
            }
        );
        assert_eq!(h["confidence"], "確定");
        assert_eq!(h["basis"].as_array().unwrap().len(), 2);
        assert_eq!(h["related"][0]["date"], "2030-01-04");
    }
}

/// 見られない人には、引用や要約の有無によらず、直し方と正しい値を、空でなければ「担当に確かめる」に替える。
/// 担当と管理者には元の文のまま返す。
#[test]
fn ai_text_is_replaced_for_people_who_cannot_see_the_row() {
    const ASK: &str = "担当に確かめる";
    let quote = "2030-01-03 電話（要約）「作り物」";
    let related = r#"[{"date":"2030-01-04","kind":"電話","line":"作り物の要約の文"}]"#;
    for (basis, rel) in [(quote, "[]"), ("", related), (quote, related), ("", "[]")] {
        for (how, value, want_how, want_value) in [
            ("作り物の人に聞く", "作り物の値", ASK, ASK),
            ("作り物の人に聞く", "", ASK, ""),
            ("", "作り物の値", "", ASK),
            ("", "", "", ""),
        ] {
            let mut rows = sheet("D1");
            // 正しい値を抑える決まり（capped）に当たらない区分で見る
            rows[1][2] = "文字化け".into();
            rows[1][6] = how.into();
            rows[1][7] = value.into();
            rows[1][8] = basis.into();
            rows[1][9] = rel.into();
            let base = hints_from(&rows).into_values().next().unwrap();
            for scope in [only(&["D2"]), PromiseScope::default()] {
                let mut h = base.clone();
                gate_hint(&mut h, &scope);
                assert_eq!(h["how"], want_how, "{basis} {rel} {how}");
                assert_eq!(h["value"], want_value, "{basis} {rel} {value}");
                assert_eq!(h["detail"], "作り物の指摘");
                assert_eq!(h["confidence"], base["confidence"]);
            }
            for scope in [PromiseScope::All, only(&["D1"])] {
                let mut h = base.clone();
                gate_hint(&mut h, &scope);
                assert_eq!(h["how"], how, "{scope:?}");
                assert_eq!(h["value"], value, "{scope:?}");
            }
        }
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
