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
        ..Default::default()
    }
}

fn field<'a>(draft: &'a FlowDraft, label: &str) -> &'a FlowDraftField {
    draft
        .fields
        .iter()
        .find(|f| f.label == label)
        .unwrap_or_else(|| panic!("欄「{label}」が無い"))
}

fn record(listing: &str, value: &str) -> FlowRecordValue {
    FlowRecordValue {
        deal_id: "9001".into(),
        kind: "prepublish_ok".into(),
        sub_id: listing.into(),
        value: value.into(),
        by: BY.into(),
        at: AT.into(),
    }
}

// ---------------------------------------------------------------------------
// 組み立て
// ---------------------------------------------------------------------------

#[test]
fn 記録の状態ごとに次にやることを出す() {
    let rows = vec![
        Row {
            listing: listing("1001"),
            target: true,
            fix: None,
            record: Some(record("1001", "2026-12-20")),
        },
        Row {
            listing: listing("1002"),
            target: true,
            fix: None,
            record: None,
        },
        Row {
            listing: listing("1004"),
            target: true,
            fix: None,
            record: Some(record("1004", "{壊れた値")),
        },
    ];
    let out = assemble(&task(), &rows, false, false);
    assert_eq!(out.len(), 1);
    let d = &out[0];
    assert_eq!(d.id, "records");
    assert_eq!(d.kind, FlowDraftKind::Checklist);
    assert_eq!(
        field(d, "確認済みの求人").current.as_deref(),
        Some("1 / 3 件")
    );
    assert_eq!(
        field(d, "合成求人1001（求人 1001）").current.as_deref(),
        Some("確認済み（2026-12-20・cs@example.com・2026-12-20T10:00:00+09:00）")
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
        Some("CS が「掲載前の検査」の欄で「掲載前の確認をした」を押します")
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
    assert!(body.contains("確認した日と押した人・時刻"));
    // 書く・送るものは無い
    assert!(d.would_write.is_empty() && d.would_send.is_empty() && d.switch.is_none());
    assert_eq!(d.sources[0].url.as_deref(), Some("/app/job-copy?deal=9001"));
    assert_eq!(
        d.sources[2].url.as_deref(),
        Some("https://app.hubspot.com/contacts/23708633/record/0-420/1001/")
    );
}

#[test]
fn 記録を読めなかったときは記録なしと言わない() {
    let rows = vec![Row {
        listing: listing("1001"),
        target: true,
        fix: None,
        record: None,
    }];
    let d = &assemble(&task(), &rows, false, true)[0];
    assert_eq!(
        field(d, "合成求人1001（求人 1001）").current.as_deref(),
        Some("読めませんでした")
    );
    assert!(d
        .warnings
        .iter()
        .any(|w| w.starts_with("HR_HR 側の記録を読めませんでした")));
}

#[test]
fn 対象の求人が全部公開終了なら対象が無いと書く() {
    let mut ended = listing("1001");
    ended.status = "公開終了".into();
    let rows = vec![Row {
        listing: ended,
        target: false,
        fix: None,
        record: None,
    }];
    let d = &assemble(&task(), &rows, false, false)[0];
    assert_eq!(
        field(d, "確認済みの求人").current.as_deref(),
        Some("対象の求人がありません（公開終了の 1 件は数えない）")
    );
}

#[test]
fn 公開終了の求人は確認の対象に数えない() {
    let mut ended = listing("1002");
    ended.status = "公開終了".into();
    let rows = vec![
        Row {
            listing: listing("1001"),
            target: true,
            fix: None,
            record: Some(record("1001", "2026-12-20")),
        },
        Row {
            listing: ended,
            target: false,
            fix: None,
            record: None,
        },
    ];
    let out = assemble(&task(), &rows, false, false);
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
    let out = assemble(&task(), &[], false, false);
    assert_eq!(
        field(&out[0], "確認済みの求人").current.as_deref(),
        Some("0 / 0 件")
    );
    assert_eq!(
        out[0].warnings,
        vec!["確かめる求人がまだ登録されていません。".to_string()]
    );
}

#[test]
fn 求人が多いときは切ったことをwarningsに出す() {
    let rows: Vec<Row> = (0..(MAX_LISTINGS + 5))
        .map(|i| Row {
            listing: listing(&format!("10{i:02}")),
            target: true,
            fix: None,
            record: None,
        })
        .collect();
    let out = assemble(&task(), &rows, true, false);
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
            target: true,
            fix: None,
            record: None,
        },
        Row {
            listing: b,
            target: true,
            fix: None,
            record: None,
        },
    ];
    let out = assemble(&task(), &rows, false, false);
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

    // 2-0 の保存の口（records::save）で保存して読み直した記録を、そのまま使う
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let who = super::super::super::records::Who {
        email: BY.into(),
        ..Default::default()
    };
    super::super::super::records::save(
        &audit,
        "9001",
        "prepublish_ok",
        "1001",
        "2026-12-30",
        None,
        &who,
    )
    .await
    .expect("保存");
    let mut ctx = DraftCtx::for_test(Some(std::sync::Arc::new(client)), None);
    ctx.records = super::super::super::records::of_deal(&audit, "9001")
        .await
        .expect("読み直し");
    assert_eq!(ctx.records.len(), 1);

    let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
    assert_eq!(drafts.len(), 1);
    let d = &drafts[0];
    assert_eq!(
        field(d, "確認済みの求人").current.as_deref(),
        Some("1 / 2 件")
    );
    assert_eq!(
        field(d, "合成求人A（求人 1001）").current.as_deref(),
        Some(format!("確認済み（2026-12-30・{BY}・{}）", ctx.records[0].at).as_str())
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

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

/// D318・D322: 公開中の求人は、契約の始まりの 14 日前から後 (分からなければ直近 30 日) に登録されたものだけを確かめる
#[test]
fn 確かめる求人の決まり() {
    let today = day("2026-12-31");
    let from = check_from(Some(day("2026-12-10")), today);
    assert!(is_target("公開中", Some(day("2026-11-26")), from));
    assert!(!is_target("公開中", Some(day("2026-11-25")), from));
    assert!(!is_target("公開中", None, from));
    // これから公開する求人は、登録の日によらない。終わった求人は入れない
    assert!(is_target("公開前", Some(day("2026-01-01")), from) && is_target("", None, from));
    assert!(!is_target("公開終了", Some(today), from));
    // 分からない・まだ始まっていない契約は、直近 30 日
    for start in [None, Some(day("2027-01-10"))] {
        assert_eq!(check_from(start, today), day("2026-12-01"));
    }
}

/// D322: 前の契約が終わる前に公開した求人は入れない。始まりから後の求人は、いつも入れる
#[test]
fn 前の契約と重なる分は_その終わりの翌日からにする() {
    let (from, start) = (day("2026-11-26"), day("2026-12-10"));
    let cut = |ends: &[&str]| after_previous(from, start, ends.iter().map(|d| day(d)));
    assert_eq!(cut(&[]), from);
    assert_eq!(cut(&["2026-11-25"]), from);
    assert_eq!(cut(&["2026-11-20", "2026-12-04"]), day("2026-12-05"));
    assert_eq!(cut(&["2026-12-09"]), start);
    assert_eq!(cut(&["2026-12-20"]), start);
    // ずっと先まで続く契約は、並んで動く別の契約
    assert_eq!(cut(&["2027-06-30"]), from);
}

/// D321: 前から公開されていた求人が後から登録されても、公開の開始日で外す。空なら登録日で見る
#[test]
fn 公開の開始日を登録日より先に見る() {
    use super::super::listing_status::listed_on;
    let created = "2026-12-23T01:00:00Z";
    let opened = listed_on("2026-12-15T00:00:00Z", created);
    assert_eq!(opened, Some(day("2026-12-15")));
    assert!(!is_target("公開中", opened, day("2026-12-16")));
    assert_eq!(listed_on("", created), Some(day("2026-12-23")));
}

#[test]
fn 前から公開中の求人は数えず_直しが要る求人はそう出す() {
    let mut old = listing("1002");
    old.status = "公開中".into();
    let mut fixing = listing("1001");
    fixing.status = "公開中".into();
    let rows = [
        Row {
            listing: fixing,
            target: true,
            fix: Some(record("1001", "2026-12-20")),
            ..Default::default()
        },
        Row {
            listing: old,
            ..Default::default()
        },
    ];
    let d = &assemble(&task(), &rows, false, false)[0];
    assert_eq!(
        field(d, "確認済みの求人").current.as_deref(),
        Some("0 / 1 件（前から公開中の 1 件は数えない）")
    );
    let current = |label: &str| field(d, label).current.as_deref();
    assert_eq!(current("合成求人1001（求人 1001）"), Some("直しが要る"));
    assert_eq!(
        current("合成求人1002（求人 1002）"),
        Some("対象外（この契約より前に公開した求人）")
    );
}
