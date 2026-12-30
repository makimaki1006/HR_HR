//! 値はすべて架空。

use super::*;

#[test]
fn 取引の値は読めるものだけ入れる() {
    let p: Props = [
        ("company_name", " 株式会社架空 "),
        ("sales_amount", "1476000"),
        ("contract_start_date", "2026-08-10"),
        ("contract_period", "12"),
        ("contract_plan", ""),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), Some(v.to_string())))
    .collect();
    let d = deal_values(&p);
    assert_eq!(d.company.as_deref(), Some("株式会社架空"));
    assert_eq!(
        (d.amount, d.months, d.plan),
        (Some(1_476_000), Some(12), None)
    );
    assert_eq!(d.start, "2026-08-10".parse().ok());
    // 端数のある金額は丸めない
    let p: Props = [("sales_amount".to_string(), Some("100.5".to_string()))].into();
    assert_eq!(deal_values(&p).amount, None);
}

#[test]
fn ステージは表示名で1つに決まるときだけ() {
    let v = json!({"results": [
        {"id": "other", "stages": [{"id": "x", "label": "計上待ち"}]},
        {"id": PIPELINE, "stages": [
            {"id": "1", "label": "計上待ち"},
            {"id": "2", "label": "計上済"},
            {"id": "3", "label": "MF計上済み"}
        ]}
    ]});
    let s = parse_stages(&v);
    assert_eq!(stage_id(&s, "計上待ち").as_deref(), Some("1"));
    assert_eq!(stage_id(&s, "計上済み").as_deref(), Some("2"));
    assert_eq!(stage_id(&s, "MF計上済").as_deref(), Some("3"));
    assert_eq!(stage_id(&s, "キャンセル"), None);
}
