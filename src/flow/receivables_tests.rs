//! 債権管理の取引の読み方。値はすべて架空。

use super::*;
use crate::flow::rules::PipelineDef;

/// 本物と同じ名前のステージを持つ債権管理
pub(crate) fn pipeline() -> PipelineDef {
    let stages = [
        ("52019780", "請求書日付入力"),
        ("52019781", "請求書発行"),
        ("52019782", "請求書発送"),
        ("52019783", "着金待ち"),
        ("1134631840", "口振着金待ち"),
        ("52019784", "未入金"),
        ("52019785", "着金済み"),
        ("52019786", "一括請求_請求無し"),
        ("52035896", "回収不能"),
    ];
    PipelineDef {
        id: PIPELINE.into(),
        label: "債権管理".into(),
        stages: (stages.iter())
            .map(|(id, l)| (id.to_string(), l.to_string()))
            .collect(),
    }
}

fn stages() -> Stages {
    Stages::of(&Pipelines {
        deals: vec![pipeline()],
        applicants: vec![],
    })
    .unwrap()
}

fn deal(props: &[(&str, &str)]) -> Receivable {
    let get = |k: &str| match k {
        "pipeline" => Some(PIPELINE.to_string()),
        k => (props.iter().find(|(n, _)| *n == k)).map(|(_, v)| v.to_string()),
    };
    parse("1", get, &stages()).unwrap()
}

#[test]
fn 期日は名前の回と同じ番号の入金日() {
    let dues = [("nyuukin_1", "2026-11-30"), ("nyuukin_2", "2026-12-31")];
    let of = |name: &str, n: usize| {
        let mut p = vec![("dealname", name), ("dealstage", "1134631840")];
        p.extend(&dues[..n]);
        deal(&p)
    };
    let second = of("架空商事 分割②", 2);
    assert_eq!(second.due_on, "2026-12-31".parse().ok());
    assert_eq!((second.nth, second.kind), (Some(2), Kind::Waiting));
    // 自分の回が空なら、ほかの回の日を借りない。回が読めなければ、1 つだけ入っている日を使う
    assert_eq!(of("架空商事 分割③", 2).due_on, None);
    assert_eq!(of("架空商事", 2).due_on, None);
    assert_eq!(of("架空商事", 1).due_on, "2026-11-30".parse().ok());
}

#[test]
fn 回収不能や請求無しは入金待ちにも未入金にも数えない() {
    for stage in ["52035896", "52019786", "知らないステージ"] {
        assert_eq!(deal(&[("dealstage", stage)]).kind, Kind::Other);
    }
    // 要るステージが見つからなければ、読み違えたまま出さない
    let mut p = pipeline();
    p.stages.retain(|(_, l)| l != "未入金");
    let defs = Pipelines {
        deals: vec![p],
        applicants: vec![],
    };
    assert_eq!(Stages::of(&defs), None);
}

#[test]
fn 印との食い違いは言い切れるときだけ() {
    let of = |k: &[(Kind, &str)]| -> Vec<Linked> {
        (k.iter())
            .map(|(kind, stage)| Linked {
                id: "1".into(),
                kind: *kind,
                stage: stage.to_string(),
            })
            .collect()
    };
    let paid = (Kind::Paid, "着金済み");
    let waiting = (Kind::Waiting, "着金待ち");
    let unpaid = (Kind::Unpaid, "未入金");
    let said = |s: &str| Some(format!("HubSpot の債権管理は「{s}」"));
    assert_eq!(conflict(PAID, &of(&[paid, unpaid])), said("未入金"));
    assert_eq!(conflict(PAID, &of(&[paid, waiting])), None);
    assert_eq!(conflict(NOT_PAID, &of(&[paid, waiting])), None);
    assert_eq!(conflict(NOT_PAID, &[]), None);
    assert_eq!(conflict("", &of(&[unpaid])), None);
    // どの行にも出なくなるステージは、名前を出して食い違いにする
    for stage in ["回収不能", "返金済", "キャンセル発生", "一括請求_請求無し"]
    {
        assert_eq!(
            conflict(NOT_PAID, &of(&[(Kind::Other, stage)])),
            said(stage)
        );
    }
    let before = (Kind::Before, "請求書日付入力");
    assert_eq!(conflict(NOT_PAID, &of(&[before])), said("請求書日付入力"));
}

/// 請求金額だけの債権 1 件 (ほかの部品の試験用)
pub(crate) fn bill(amount: i64) -> Receivable {
    deal(&[
        ("dealstage", "52019780"),
        ("billing_amount", &amount.to_string()),
    ])
}

/// 番号・会社・金額・ステージ・期日のある債権 1 件 (請求日は 2026-11-30)
pub(crate) fn bill_of(id: &str, company: &str, amount: i64, stage: &str, due: &str) -> Receivable {
    Receivable {
        id: id.into(),
        ..deal(&[
            ("company_name", company),
            ("dealname", "架空 分割①"),
            ("dealstage", stage),
            ("billing_amount", &amount.to_string()),
            ("nyuukin_1", due),
            ("claim_day_1", "2026-11-30"),
        ])
    }
}
