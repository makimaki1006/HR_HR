//! prepublish（3-5）の試験。値はすべて架空（求人名・担当者のメールは作ったもの）。

use super::super::listing_status::tests::{fake, task};
use super::*;

const BY: &str = "cs@example.com";
const AT: &str = "2026-12-20T10:00:00+09:00";

fn listing(id: &str) -> ListingRow {
    ListingRow {
        id: id.into(),
        title: format!("合成求人{id}"),
        status: "公開前".into(),
        entered_at: String::new(),
    }
}

fn field<'a>(draft: &'a FlowDraft, label: &str) -> &'a FlowDraftField {
    draft
        .fields
        .iter()
        .find(|f| f.label == label)
        .unwrap_or_else(|| panic!("欄「{label}」が無い"))
}

// ---------------------------------------------------------------------------
// 記録の中身の型
// ---------------------------------------------------------------------------

#[test]
fn 押した人と時刻が残る() {
    let value = appended(None, PrepublishState::Ok, BY, AT).expect("足せる");
    let log = PrepublishLog::decode(&value).expect("読める");
    assert_eq!(
        log.entries,
        vec![PrepublishEntry {
            state: PrepublishState::Ok,
            by: BY.into(),
            at: AT.into()
        }]
    );
    assert!(log.is_ok());
    assert_eq!(log.confirmed_day(), NaiveDate::from_ymd_opt(2026, 12, 20));
    // 保存される値の形（1 行の JSON）
    assert_eq!(
        value,
        r#"{"entries":[{"state":"ok","by":"cs@example.com","at":"2026-12-20T10:00:00+09:00"}]}"#
    );
}

#[test]
fn 取り消しても押した記録と取り消しの両方が残る() {
    let first = appended(None, PrepublishState::Ok, BY, AT).expect("足せる");
    let second = appended(
        Some(&first),
        PrepublishState::Cancelled,
        "manager@example.com",
        "2026-12-21T09:00:00+09:00",
    )
    .expect("足せる");
    let log = PrepublishLog::decode(&second).expect("読める");
    assert_eq!(log.entries.len(), 2);
    // 前の記録は消えていない
    assert_eq!(log.entries[0].state, PrepublishState::Ok);
    assert_eq!(log.entries[0].by, BY);
    assert_eq!(log.entries[0].at, AT);
    // 取り消した人と時刻も残る
    assert_eq!(log.entries[1].state, PrepublishState::Cancelled);
    assert_eq!(log.entries[1].by, "manager@example.com");
    assert_eq!(log.entries[1].at, "2026-12-21T09:00:00+09:00");
    // いまは取り消し済み（確認した日としては使わない）
    assert!(!log.is_ok());
    assert_eq!(log.confirmed_day(), None);
}

#[test]
fn 取り消しのあと押し直すと確認済みに戻る() {
    let mut log = PrepublishLog::default();
    log.press(BY, AT).unwrap();
    log.cancel(BY, "2026-12-21T09:00:00+09:00").unwrap();
    log.press(BY, "2026-12-22T11:00:00+09:00").unwrap();
    assert_eq!(log.entries.len(), 3);
    assert!(log.is_ok());
    assert_eq!(log.confirmed_day(), NaiveDate::from_ymd_opt(2026, 12, 22));
}

#[test]
fn 読めない値には足さない() {
    for bad in [
        "{壊れた JSON",
        "2026-12-20",
        "{}",
        r#"{"entries":[{"state":"ok"}]}"#,
    ] {
        let err = appended(Some(bad), PrepublishState::Ok, BY, AT).expect_err("足してはいけない");
        assert_eq!(err, "いまの記録が読めないので足せません", "{bad}");
    }
    // 空は「まだ記録が無い」として扱う
    assert!(appended(Some("  "), PrepublishState::Ok, BY, AT).is_ok());
    // 1 件でも読めない記録は、まとめて読めない
    assert!(PrepublishLog::decode(
        r#"{"entries":[{"state":"ok","by":"","at":"2026-12-20T10:00:00+09:00"}]}"#
    )
    .is_none());
    // 知らない項目がある形も読めない（あとから足された項目を黙って捨てない）
    assert!(PrepublishLog::decode(r#"{"entries":[],"extra":1}"#).is_none());
}

#[test]
fn 押した人が空や時刻の形が違うものは足さない() {
    let mut log = PrepublishLog::default();
    assert_eq!(log.press("", AT).unwrap_err(), "押した人が読めません");
    assert_eq!(
        log.press(BY, "2026-12-20").unwrap_err(),
        "押した時刻が RFC 3339 の形ではありません"
    );
    assert!(log.entries.is_empty());
    // 押した人が空のままでは、前の値を消さない（足さない）
    assert!(appended(
        Some(&appended(None, PrepublishState::Ok, BY, AT).unwrap()),
        PrepublishState::Cancelled,
        "",
        AT
    )
    .is_err());
}

#[test]
fn 画面が送った印から押した動きを決める() {
    assert_eq!(state_of_request("ok"), Ok(PrepublishState::Ok));
    assert_eq!(state_of_request(" cancel "), Ok(PrepublishState::Cancelled));
    let err = state_of_request("2026-12-20").expect_err("印ではない");
    assert!(err.contains("印ではありません"), "{err}");
}

#[test]
fn 溜まりすぎたら古い分から捨てる() {
    let mut log = PrepublishLog::default();
    for i in 0..(MAX_ENTRIES + 2) {
        log.press(&format!("cs{i}@example.com"), AT).unwrap();
    }
    assert_eq!(log.entries.len(), MAX_ENTRIES);
    assert_eq!(log.entries[0].by, "cs2@example.com");
    assert_eq!(
        log.entries[MAX_ENTRIES - 1].by,
        format!("cs{}@example.com", MAX_ENTRIES + 1)
    );
    assert!(log.is_ok());
}

#[test]
fn encodeとdecodeの往復() {
    let mut log = PrepublishLog::default();
    log.press(BY, AT).unwrap();
    log.cancel("manager@example.com", "2026-12-21T09:00:00+09:00")
        .unwrap();
    let text = log.encode();
    assert_eq!(PrepublishLog::decode(&text), Some(log.clone()));
    assert_eq!(PrepublishLog::decode(&format!("  {text}  ")), Some(log));
    assert_eq!(PrepublishLog::decode(""), None);
}

// ---------------------------------------------------------------------------
// 組み立て
// ---------------------------------------------------------------------------

#[test]
fn 記録の状態ごとに次にやることを出す() {
    let mut ok = PrepublishLog::default();
    ok.press(BY, AT).unwrap();
    let mut cancelled = PrepublishLog::default();
    cancelled.press(BY, AT).unwrap();
    cancelled
        .cancel("manager@example.com", "2026-12-21T09:00:00+09:00")
        .unwrap();
    let rows = vec![
        Row {
            listing: listing("1001"),
            record: Some(ok.encode()),
        },
        Row {
            listing: listing("1002"),
            record: None,
        },
        Row {
            listing: listing("1003"),
            record: Some(cancelled.encode()),
        },
        Row {
            listing: listing("1004"),
            record: Some("{壊れた JSON".into()),
        },
    ];
    let out = assemble(&task(), &rows, false);
    assert_eq!(out.len(), 1);
    let d = &out[0];
    assert_eq!(d.id, "records");
    assert_eq!(d.kind, FlowDraftKind::Checklist);
    assert_eq!(
        field(d, "確認済みの求人").current.as_deref(),
        Some("1 / 4 件")
    );
    assert_eq!(
        field(d, "合成求人1001（求人 1001）").current.as_deref(),
        Some("確認済み（cs@example.com・2026-12-20T10:00:00+09:00）")
    );
    assert_eq!(
        field(d, "合成求人1001（求人 1001）").proposed.as_deref(),
        Some("媒体に入稿します（公開は人が押します）")
    );
    assert_eq!(
        field(d, "合成求人1002（求人 1002）").current.as_deref(),
        Some("記録なし")
    );
    assert_eq!(
        field(d, "合成求人1002（求人 1002）").proposed.as_deref(),
        Some("CS が案件管理で「掲載前の確認をした」を押します")
    );
    assert_eq!(
        field(d, "合成求人1003（求人 1003）").current.as_deref(),
        Some("取り消し済み（manager@example.com・2026-12-21T09:00:00+09:00）")
    );
    assert_eq!(
        field(d, "合成求人1003（求人 1003）").proposed.as_deref(),
        Some("原稿を直して、もう一度「掲載前の確認をした」を押します")
    );
    assert_eq!(
        field(d, "合成求人1004（求人 1004）").current.as_deref(),
        Some("記録が読めません")
    );
    assert_eq!(
        d.warnings,
        vec!["記録が読めない求人が 1 件あります。確認済みとは扱いません。".to_string()]
    );
    let body = d.body_text.as_deref().expect("説明");
    assert!(body.contains("押した人と時刻"));
    assert!(body.contains("取り消した人と時刻も残ります"));
    // 書く・送るものは無い
    assert!(d.would_write.is_empty() && d.would_send.is_empty() && d.switch.is_none());
    assert_eq!(d.sources[0].url.as_deref(), Some("/app/job-copy?deal=9001"));
    assert_eq!(
        d.sources[2].url.as_deref(),
        Some("https://app.hubspot.com/contacts/23708633/record/0-420/1001/")
    );
}

#[test]
fn 公開終了の求人は確認の対象に数えない() {
    let mut ok = PrepublishLog::default();
    ok.press(BY, AT).unwrap();
    let mut ended = listing("1002");
    ended.status = "公開終了".into();
    let rows = vec![
        Row {
            listing: listing("1001"),
            record: Some(ok.encode()),
        },
        Row {
            listing: ended,
            record: None,
        },
    ];
    let out = assemble(&task(), &rows, false);
    let d = &out[0];
    // 公開終了の求人に記録が無くても、対象の 1 件が確認済みなら全部そろっている
    assert_eq!(
        field(d, "確認済みの求人").current.as_deref(),
        Some("1 / 1 件（公開終了の 1 件は数えない）")
    );
    let f = field(d, "合成求人1002（求人 1002）");
    assert_eq!(f.current.as_deref(), Some("対象外（公開終了）"));
    assert_eq!(f.proposed, None);
}

#[test]
fn 求人が無ければwarningsに出す() {
    let out = assemble(&task(), &[], false);
    assert_eq!(
        field(&out[0], "確認済みの求人").current.as_deref(),
        Some("0 / 0 件")
    );
    assert_eq!(
        out[0].warnings,
        vec!["この案件に求人がありません。".to_string()]
    );
}

#[test]
fn 求人が多いときは切ったことをwarningsに出す() {
    let rows: Vec<Row> = (0..(MAX_LISTINGS + 5))
        .map(|i| Row {
            listing: listing(&format!("10{i:02}")),
            record: None,
        })
        .collect();
    let out = assemble(&task(), &rows, true);
    let d = &out[0];
    assert!(d
        .warnings
        .iter()
        .any(|w| w == "求人が 50 件を超えています。最初の 50 件だけ見ています"));
    assert!(d
        .warnings
        .iter()
        .any(|w| w == "求人が 55 件あります。求人ごとのリンクは最初の 10 件だけ出しています"));
    assert_eq!(d.sources.len(), 2 + MAX_LISTING_SOURCES);
}

#[test]
fn 同じ求人名でも欄の名前を区別する() {
    let mut a = listing("1001");
    let mut b = listing("1002");
    a.title = "同じ名前".into();
    b.title = "同じ名前".into();
    let rows = vec![
        Row {
            listing: a,
            record: None,
        },
        Row {
            listing: b,
            record: None,
        },
    ];
    let out = assemble(&task(), &rows, false);
    assert_eq!(out[0].fields.len(), 3);
    assert_eq!(out[0].fields[1].label, "同じ名前（求人 1001）");
    assert_eq!(out[0].fields[2].label, "同じ名前（求人 1002）");
}

// ---------------------------------------------------------------------------
// 読み取りつきの試験（偽 HubSpot）
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 偽のhubspotと記録から求人ごとの状態を並べる() {
    let mut hs = fake::FakeHubSpot::default();
    hs.object(
        "0-420",
        "1001",
        serde_json::json!({"hs_name": "合成求人A", "kyuujin_status": "公開前"}),
    );
    hs.object(
        "0-420",
        "1002",
        serde_json::json!({"hs_name": "合成求人B", "kyuujin_status": "公開前"}),
    );
    hs.link("deals", "0-420", "9001", &["1001", "1002"]);
    let (hs, client) = fake::start(hs).await;

    let mut ok = PrepublishLog::default();
    ok.press(BY, AT).unwrap();
    let mut ctx = DraftCtx::for_test(Some(std::sync::Arc::new(client)), None);
    ctx.records = vec![FlowRecordValue {
        deal_id: "9001".into(),
        kind: "prepublish_ok".into(),
        sub_id: "1001".into(),
        value: ok.encode(),
        by: BY.into(),
        at: AT.into(),
    }];

    let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
    assert_eq!(drafts.len(), 1);
    let d = &drafts[0];
    assert_eq!(
        field(d, "確認済みの求人").current.as_deref(),
        Some("1 / 2 件")
    );
    assert_eq!(
        field(d, "合成求人A（求人 1001）").current.as_deref(),
        Some("確認済み（cs@example.com・2026-12-20T10:00:00+09:00）")
    );
    assert_eq!(
        field(d, "合成求人B（求人 1002）").current.as_deref(),
        Some("記録なし")
    );
    assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    let paths = hs.paths();
    assert!(paths
        .iter()
        .any(|p| p == "/crm/v4/objects/deals/9001/associations/0-420"));
    assert!(paths
        .iter()
        .any(|p| p == "/crm/v3/objects/0-420/batch/read"));
    assert!(paths
        .iter()
        .all(|p| !p.contains("patch") && !p.contains("search")));
}

#[tokio::test(flavor = "multi_thread")]
async fn 取引以外には出さない() {
    let mut t = task();
    t.object_type = super::super::super::FlowObjectType::Applicant;
    let err = DRAFTER
        .build(&t, &DraftCtx::for_test(None, None))
        .await
        .expect_err("取引以外は断る");
    assert_eq!(err.0, "この下書きは取引の「やること」にだけ出せます");
}
