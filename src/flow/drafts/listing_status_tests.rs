//! listing_status（2-9）の試験。値はすべて架空（取引名・求人名・担当者のメールは作ったもの）。
//!
//! `fake` は 2-8・3-5 の試験も使う偽 HubSpot（読む道だけ。書く道は無い）。

use super::*;

fn now() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("2026-12-15T10:00:00+09:00").expect("固定の時刻")
}

pub(crate) fn task() -> FlowTask {
    FlowTask {
        key: "J20:9001:1767225600".into(),
        junction: "J20".into(),
        junction_label: "求人を掲載する".into(),
        step_from: "初回 MTG が済んだ".into(),
        action: "求人の初稿・レビューを済ませて掲載する".into(),
        assignee_email: Some("cs@example.com".into()),
        assignee_name: Some("担当1".into()),
        assignee_missing: false,
        assignee_source: super::super::super::AssigneeSource::DealField,
        has_draft: true,
        object_type: super::super::super::FlowObjectType::Deal,
        object_id: "9001".into(),
        title: "合成会社の案件".into(),
        started_at: "2026-12-01T09:00:00+09:00".into(),
        due_on: "2026-12-15".into(),
        overdue_days: 0,
        count: None,
        carried_count: None,
        meeting_on: None,
        ends_on: None,
        can_mark_done: false,
        hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/9001/".into(),
        app_url: Some("/app/job-copy?deal=9001".into()),
    }
}

fn listing(id: &str, status: &str) -> ListingRow {
    ListingRow {
        id: id.into(),
        title: format!("合成求人{id}"),
        status: status.into(),
        entered_at: "2026-12-10T00:00:00Z".into(),
        ..Default::default()
    }
}

fn run(status: &str) -> AutoRun {
    AutoRun {
        id: format!("run-{status}"),
        stage: "first".into(),
        status: status.into(),
        created_at: "2026-12-05T03:00:00Z".into(),
        updated_at: "2026-12-05T03:10:00Z".into(),
        error: String::new(),
    }
}

fn draft_row(confirmation: &str) -> TransferDraftRow {
    TransferDraftRow {
        listing_id: "1001".into(),
        medium: "airwork".into(),
        confirmation: confirmation.into(),
        created_at: "2026-12-13T03:00:00Z".into(),
        updated_at: "2026-12-13T03:00:00Z".into(),
        updated_by: "cs@example.com".into(),
    }
}

fn post_row(id: &str, kind: &str, visibility: &str, voids: &str) -> TransferPostRow {
    TransferPostRow {
        id: id.into(),
        listing_id: "1001".into(),
        medium: "airwork".into(),
        kind: kind.into(),
        visibility: visibility.into(),
        media_ref: String::new(),
        voids: voids.into(),
        by: "cs@example.com".into(),
        at: "2026-12-14T05:00:00Z".into(),
    }
}

fn inputs(
    listings: Vec<ListingRow>,
    runs: Option<Vec<AutoRun>>,
    transfer: Option<TransferRows>,
) -> Inputs {
    Inputs {
        listings,
        listings_truncated: false,
        runs,
        transfer,
        live: Some(live::Found::default()),
        now: now(),
    }
}

fn field<'a>(draft: &'a FlowDraft, label: &str) -> &'a FlowDraftField {
    draft
        .fields
        .iter()
        .find(|f| f.label == label)
        .unwrap_or_else(|| panic!("欄「{label}」が無い"))
}

const CONFIRMED: &str =
    r#"{"by":"cs@example.com","at":"2026-12-14T03:00:00Z","content_hash":"h1"}"#;

#[test]
fn 何も無いときは止まっている所が初稿で掲載0件の印が出る() {
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開前")],
            Some(vec![]),
            Some(TransferRows::default()),
        ),
    );
    assert_eq!(out.len(), 1);
    let d = &out[0];
    assert_eq!(d.id, "status");
    assert_eq!(d.kind, FlowDraftKind::Checklist);
    assert_eq!(d.title, "初稿・転載案・掲載の動き（止まっている所: 初稿）");
    assert_eq!(field(d, "初稿").current.as_deref(), Some("まだありません"));
    assert_eq!(
        field(d, "初稿").proposed.as_deref(),
        Some("CS が案件管理で初稿（求人票の自動作成）を始めます")
    );
    assert_eq!(
        field(d, "転載案").current.as_deref(),
        Some("まだありません")
    );
    assert_eq!(
        field(d, "確認").current.as_deref(),
        Some("確認する案がありません")
    );
    assert_eq!(
        field(d, "媒体に入れる").current.as_deref(),
        Some("記録がありません")
    );
    assert_eq!(
        field(d, "掲載中の求人").current.as_deref(),
        Some("0 件（求人 1 件）")
    );
    assert_eq!(
        d.warnings,
        vec!["掲載中の求人が 0 件です（掲載が 0 件）".to_string()]
    );
    // 作る・書く・送るものは無い
    assert!(d.would_write.is_empty() && d.would_send.is_empty() && d.switch.is_none());
    assert!(d.body_text.is_none() && d.mail.is_none());
    // 入口
    assert_eq!(d.sources[0].url.as_deref(), Some("/app/job-copy?deal=9001"));
    assert_eq!(
        d.sources[1].url.as_deref(),
        Some("https://app.hubspot.com/contacts/23708633/record/0-3/9001/")
    );
    assert_eq!(
        d.sources[2].label,
        "合成求人1001（公開前・2026-12-10 から）"
    );
    assert_eq!(
        d.sources[2].url.as_deref(),
        Some("https://app.hubspot.com/contacts/23708633/record/0-420/1001/")
    );
}

#[test]
fn 全部進んでいれば止まっている所は無い() {
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開中")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED)],
                posts: vec![post_row("p1", "posted", "public", "")],
            }),
        ),
    );
    let d = &out[0];
    assert_eq!(d.title, "初稿・転載案・掲載の動き（すべて進んでいます）");
    assert_eq!(
        field(d, "初稿").current.as_deref(),
        Some("あり（初稿・2026-12-05 作成）")
    );
    assert_eq!(field(d, "初稿").proposed, None);
    assert_eq!(
        field(d, "転載案").current.as_deref(),
        Some("あり（1 案・1 媒体）")
    );
    assert_eq!(
        field(d, "確認").current.as_deref(),
        Some("確認済み（2026-12-14）")
    );
    assert_eq!(
        field(d, "媒体に入れる").current.as_deref(),
        Some("公開した記録が 1 件")
    );
    assert_eq!(
        field(d, "掲載中の求人").current.as_deref(),
        Some("1 件（求人 1 件）")
    );
    // 掲載まで済んだら、取引のステージを移すこと (人が HubSpot で) と、その後の見張りを出す
    assert!(field(d, "掲載中の求人")
        .proposed
        .as_deref()
        .is_some_and(|p| p.contains("求人出稿完了") && p.contains("見張り")));
    assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    // 転載案の画面は、案のある求人を示す
    assert_eq!(d.sources[2].label, "転載案の画面（合成求人1001）");
    assert_eq!(
        d.sources[2].url.as_deref(),
        Some("/app/job-copy?deal=9001&listing=1001")
    );
}

/// D318: 自動作成を使わずに登録された公開中の求人では、初稿で止まっていると言わない
#[test]
fn 公開中の求人は初稿で止めず_転載案を作れない求人票ならそう書く() {
    for (hrh, want) in [(true, "まだありません"), (false, "作れません")] {
        let mut l = listing("1001", "公開中");
        l.hrh = hrh;
        let rows = inputs(vec![l], Some(vec![]), Some(TransferRows::default()));
        let d = &assemble(&task(), &rows)[0];
        let current = |label: &str| field(d, label).current.clone().unwrap();
        assert!(current("初稿").contains("公開中の求人があります"));
        assert!(current("転載案").starts_with(want), "{}", current("転載案"));
        let post = field(d, "媒体に入れる").proposed.as_deref().unwrap();
        assert!(post.contains("載せないなら"), "{post}");
    }
}

/// D321: 同じ求人がもう公開中の媒体は「もう公開中です」と出して案を数えず、決めきれない・読めないときは先頭に書く
#[test]
fn もう公開中の媒体は載せるよう促さない() {
    use crate::handlers::job_copy_live::transfer::live::{TransferLive, TransferLiveJob};
    let live = |same: bool| {
        let job = TransferLiveJob {
            listing_id: "2001".into(),
            title: "架空の求人".into(),
            place: "見本市".into(),
            other_deal: !same,
            matched: true,
        };
        let medium = TransferLive {
            medium: "airwork".into(),
            same,
            jobs: vec![job],
            more: 0,
        };
        Some(live::Found {
            media: HashMap::from([("1001".to_string(), vec![medium])]),
            company_unread: if same {
                Default::default()
            } else {
                ["1001".to_string()].into()
            },
        })
    };
    let made = |live, posts| {
        let mut i = inputs(
            vec![listing("1001", "公開中")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED)],
                posts,
            }),
        );
        i.live = live;
        assemble(&task(), &i).remove(0)
    };
    let current = |d: &FlowDraft, l: &str| field(d, l).current.clone().unwrap();
    let d = made(live(true), vec![]);
    let note = current(&d, "AirWork（合成求人1001）");
    assert!(note.starts_with("もう公開中です: 架空の求人"), "{note}");
    assert_eq!(current(&d, "確認"), "確認する案がありません");
    let d = made(live(false), vec![]);
    let notes = d.warnings.join("\n");
    assert!(
        notes.contains("同じ求人でないか確かめてください"),
        "{notes}"
    );
    assert!(
        notes.contains("別の取引の求人。求人名と勤務地が同じ"),
        "{notes}"
    );
    assert!(
        notes.contains("ほかの取引の求人を見られませんでした"),
        "{notes}"
    );
    assert_eq!(current(&d, "確認"), "確認済み（2026-12-14）");
    let d = made(None, vec![]);
    assert!(
        d.warnings[0].contains("読めませんでした"),
        "{:?}",
        d.warnings
    );
    // HR_HR から入れて公開された求人なら、済んだ工程として数える
    let d = made(live(true), vec![post_row("p1", "posted", "public", "")]);
    assert!(d.title.contains("すべて進んでいます"), "{}", d.title);
}

#[test]
fn 確認が7日を過ぎると確認し直しになりそこに止まる() {
    let old = r#"{"by":"cs@example.com","at":"2026-12-01T00:00:00Z","content_hash":"h1"}"#;
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開前")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(old)],
                posts: vec![],
            }),
        ),
    );
    let d = &out[0];
    assert_eq!(d.title, "初稿・転載案・掲載の動き（止まっている所: 確認）");
    assert_eq!(
        field(d, "確認").current.as_deref(),
        Some("確認が古い（1 案・7 日超）")
    );
    assert_eq!(
        field(d, "確認").proposed.as_deref(),
        Some("CS が確認し直します")
    );
}

#[test]
fn 転載案の一部だけ確認済みなら確認で止まる() {
    let mut second = draft_row("");
    second.medium = "aidem".into();
    let mut third = draft_row("");
    third.medium = "jmty".into();
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開前")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED), second, third],
                posts: vec![],
            }),
        ),
    );
    let d = &out[0];
    assert_eq!(d.title, "初稿・転載案・掲載の動き（止まっている所: 確認）");
    assert_eq!(
        field(d, "確認").current.as_deref(),
        Some("一部だけ確認済み（確認済み 1 案・未確認 2 案）")
    );
    assert_eq!(
        field(d, "確認").proposed.as_deref(),
        Some("CS が残りの転載案を確認して「確認した」を押します")
    );
}

#[test]
fn 確認の記録が読めない転載案は未確認として扱いwarningsに出す() {
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開前")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row("{壊れた JSON")],
                posts: vec![],
            }),
        ),
    );
    let d = &out[0];
    assert_eq!(field(d, "確認").current.as_deref(), Some("未確認"));
    assert!(d
        .warnings
        .iter()
        .any(|w| w == "確認の記録が読めない転載案が 1 件あります（未確認として扱います）"));
}

#[test]
fn 取り消した入れた記録は入れていないことになる() {
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開前")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED)],
                posts: vec![
                    post_row("p1", "posted", "public", ""),
                    post_row("p2", "voided", "", "p1"),
                ],
            }),
        ),
    );
    let d = &out[0];
    assert_eq!(
        d.title,
        "初稿・転載案・掲載の動き（止まっている所: 媒体に入れる）"
    );
    assert_eq!(
        field(d, "媒体に入れる").current.as_deref(),
        Some("記録がありません")
    );
    assert_eq!(
        field(d, "媒体に入れる").proposed.as_deref(),
        Some("CS が媒体に入れます（公開は人が押します）")
    );
}

#[test]
fn 入れ始めの記録だけなら入れ終わったら押す() {
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開前")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED)],
                posts: vec![post_row("p1", "started", "", "")],
            }),
        ),
    );
    let d = &out[0];
    assert_eq!(
        field(d, "媒体に入れる").current.as_deref(),
        Some("入れ始めの記録が 1 件")
    );
    assert_eq!(
        field(d, "媒体に入れる").proposed.as_deref(),
        Some("入れ終わったら「入れた」を押します")
    );
}

#[test]
fn 実行が作成中と失敗のときの文() {
    let running = assemble(
        &task(),
        &inputs(
            vec![],
            Some(vec![run("running")]),
            Some(TransferRows::default()),
        ),
    );
    assert_eq!(
        field(&running[0], "初稿").current.as_deref(),
        Some("作成中")
    );
    assert_eq!(
        field(&running[0], "初稿").proposed.as_deref(),
        Some("終わるのを待ちます（止まっていれば案件管理で作り直します）")
    );

    let mut failed = run("failed");
    failed.error = "MiniMax が答えませんでした".into();
    let out = assemble(
        &task(),
        &inputs(vec![], Some(vec![failed]), Some(TransferRows::default())),
    );
    assert_eq!(
        field(&out[0], "初稿").current.as_deref(),
        Some("失敗（MiniMax が答えませんでした）")
    );
    assert_eq!(
        field(&out[0], "初稿").proposed.as_deref(),
        Some("CS が案件管理で作り直します")
    );
    // 求人が無ければ転載案も掲載も「まだ無い」側に出る
    assert_eq!(
        field(&out[0], "転載案").current.as_deref(),
        Some("求人がまだありません")
    );
    assert_eq!(
        field(&out[0], "掲載中の求人").current.as_deref(),
        Some("求人がありません")
    );
}

#[test]
fn 読めなかったときは空と区別してwarningsに出す() {
    let out = assemble(&task(), &inputs(vec![], None, None));
    let d = &out[0];
    assert_eq!(
        field(d, "初稿").current.as_deref(),
        Some("読めませんでした")
    );
    assert_eq!(
        field(d, "転載案").current.as_deref(),
        Some("読めませんでした")
    );
    assert_eq!(
        field(d, "確認").current.as_deref(),
        Some("読めませんでした")
    );
    assert_eq!(
        field(d, "媒体に入れる").current.as_deref(),
        Some("読めませんでした")
    );
    for want in [
        "初稿（求人票の自動作成）の記録を読めませんでした",
        "転載案の記録を読めませんでした",
        "媒体に入れた記録を読めませんでした",
    ] {
        assert!(
            d.warnings.iter().any(|w| w == want),
            "{want} が無い: {:?}",
            d.warnings
        );
    }
    // 求人が無いので「掲載が 0 件」とは言わない
    assert!(!d.warnings.iter().any(|w| w.contains("掲載が 0 件")));
}

#[test]
fn 求人が多いときは切ったことをwarningsに出す() {
    let many: Vec<ListingRow> = (0..MAX_LISTINGS)
        .map(|i| listing(&format!("10{i:02}"), "公開前"))
        .collect();
    let mut input = inputs(many, Some(vec![]), Some(TransferRows::default()));
    input.listings_truncated = true;
    let out = assemble(&task(), &input);
    let d = &out[0];
    assert!(d
        .warnings
        .iter()
        .any(|w| w == "求人が 50 件を超えています。最初の 50 件だけ見ています"));
    assert!(d
        .warnings
        .iter()
        .any(|w| w == "求人が 50 件あります。求人ごとの状態は最初の 10 件だけ出しています"));
    // 案件管理・取引・求人 10 件
    assert_eq!(d.sources.len(), 2 + MAX_LISTING_SOURCES);
}

#[test]
fn 状態が読めない求人はwarningsに出す() {
    let out = assemble(
        &task(),
        &inputs(
            vec![ListingRow {
                id: "1001".into(),
                title: String::new(),
                status: String::new(),
                entered_at: String::new(),
                ..Default::default()
            }],
            Some(vec![]),
            Some(TransferRows::default()),
        ),
    );
    let d = &out[0];
    assert!(d
        .warnings
        .iter()
        .any(|w| w == "状態が読めない求人が 1 件あります"));
    assert_eq!(d.sources[2].label, "求人 1001（状態不明）");
}

// ---------------------------------------------------------------------------
// 読み取りつきの試験（偽 HubSpot・偽の監査 DB）
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 偽のhubspotと監査dbから初稿・転載案・入れた記録・掲載中を並べる() {
    use crate::audit::fake_turso::start_sqlite_audit;

    let mut hs = fake::FakeHubSpot::default();
    hs.object(
        "0-420",
        "1001",
        serde_json::json!({
            "hs_name": "合成求人A",
            "kyuujin_status": "公開中",
            "hs_v2_date_entered_current_stage": "2026-12-14T00:00:00Z"
        }),
    );
    hs.link("deals", "0-420", "9001", &["1001"]);
    let (hs, client) = fake::start(hs).await;

    let (audit, conn) = start_sqlite_audit().await;
    conn.lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO jobgen_auto_runs (id,stage,title,created_by,created_at,updated_at,status,base_run_id,error,result)
               VALUES ('run-1','first','合成求人A','cs@example.com','2026-12-05T03:00:00Z','2026-12-05T03:10:00Z','done','','','{}');
             INSERT INTO jobgen_auto_run_deals (run_id,deal_id) VALUES ('run-1','9001');
             INSERT INTO job_copy_transfer_drafts (source_listing_id,medium,source,field_values,account,confirmation,created_by,created_at,updated_by,updated_at)
               VALUES ('1001','airwork','{}','{}','{}','{\"by\":\"cs@example.com\",\"at\":\"2026-12-14T03:00:00Z\",\"content_hash\":\"h1\"}','cs@example.com','2026-12-13T03:00:00Z','cs@example.com','2026-12-13T03:00:00Z');
             INSERT INTO job_copy_transfer_posts (id,source_listing_id,medium,kind,visibility,media_ref,voids,by_email,at)
               VALUES ('p1','1001','airwork','posted','public','','','cs@example.com','2026-12-14T05:00:00Z');
             INSERT INTO job_copy_transfer_posts (id,source_listing_id,medium,kind,visibility,media_ref,voids,by_email,at)
               VALUES ('p2','1001','airwork','posted','private','','','cs@example.com','2026-12-14T06:00:00Z');
             INSERT INTO job_copy_transfer_posts (id,source_listing_id,medium,kind,visibility,media_ref,voids,by_email,at)
               VALUES ('p3','1001','airwork','voided','','','p2','cs@example.com','2026-12-14T07:00:00Z');",
        )
        .unwrap();

    let ctx = DraftCtx::for_test(Some(std::sync::Arc::new(client)), Some(audit));
    let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
    assert_eq!(drafts.len(), 1);
    let d = &drafts[0];
    assert_eq!(d.title, "初稿・転載案・掲載の動き（すべて進んでいます）");
    assert_eq!(
        field(d, "初稿").current.as_deref(),
        Some("あり（初稿・2026-12-05 作成）")
    );
    assert_eq!(
        field(d, "転載案").current.as_deref(),
        Some("あり（1 案・1 媒体）")
    );
    assert_eq!(
        field(d, "確認").current.as_deref(),
        Some("確認済み（2026-12-14）")
    );
    // 取り消した p2 は数えない
    assert_eq!(
        field(d, "媒体に入れる").current.as_deref(),
        Some("公開した記録が 1 件")
    );
    assert_eq!(
        field(d, "掲載中の求人").current.as_deref(),
        Some("1 件（求人 1 件）")
    );
    assert!(d.warnings.is_empty(), "{:?}", d.warnings);

    // 読んだ道（書く道は無い）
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
async fn 監査dbが無ければ読めなかったことになる() {
    let mut hs = fake::FakeHubSpot::default();
    hs.object(
        "0-420",
        "1001",
        serde_json::json!({"hs_name": "合成求人A", "kyuujin_status": "公開前"}),
    );
    hs.link("deals", "0-420", "9001", &["1001"]);
    let (_hs, client) = fake::start(hs).await;
    let ctx = DraftCtx::for_test(Some(std::sync::Arc::new(client)), None);
    let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
    let d = &drafts[0];
    assert_eq!(
        field(d, "初稿").current.as_deref(),
        Some("読めませんでした")
    );
    assert_eq!(
        field(d, "掲載中の求人").current.as_deref(),
        Some("0 件（求人 1 件）")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 求人が無ければhubspotの関連だけ読む() {
    let hs = fake::FakeHubSpot::default();
    let (hs, client) = fake::start(hs).await;
    let ctx = DraftCtx::for_test(Some(std::sync::Arc::new(client)), None);
    let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
    assert_eq!(
        field(&drafts[0], "掲載中の求人").current.as_deref(),
        Some("求人がありません")
    );
    assert_eq!(
        hs.paths(),
        vec!["/crm/v4/objects/deals/9001/associations/0-420".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 応募のやることには出さない() {
    let mut t = task();
    t.object_type = super::super::super::FlowObjectType::Applicant;
    let err = DRAFTER
        .build(&t, &DraftCtx::for_test(None, None))
        .await
        .expect_err("取引以外は断る");
    assert_eq!(err.0, "この下書きは取引の「やること」にだけ出せます");
}

// ---------------------------------------------------------------------------
// 偽 HubSpot（読む道だけ）
// ---------------------------------------------------------------------------

pub(crate) mod fake {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::{
        body::{to_bytes, Body},
        extract::State,
        http::{Request, StatusCode},
        response::Response,
        Router,
    };
    use serde_json::{json, Value};

    use crate::hubspot::{ClientOptions, HubSpotClient};

    #[derive(Default)]
    pub(crate) struct FakeHubSpot {
        /// object → id → properties
        pub(crate) objects: HashMap<String, HashMap<String, Value>>,
        /// (from, to) → from の id → to の id
        pub(crate) assoc: HashMap<(String, String), HashMap<String, Vec<String>>>,
        /// 担当者の id → JSON
        pub(crate) owners: HashMap<String, Value>,
        paths: Mutex<Vec<String>>,
    }

    impl FakeHubSpot {
        pub(crate) fn object(&mut self, object: &str, id: &str, props: Value) {
            self.objects
                .entry(object.into())
                .or_default()
                .insert(id.into(), props);
        }

        pub(crate) fn link(&mut self, from: &str, to: &str, id: &str, tos: &[&str]) {
            self.assoc
                .entry((from.into(), to.into()))
                .or_default()
                .insert(id.into(), tos.iter().map(|s| s.to_string()).collect());
        }

        pub(crate) fn owner(&mut self, id: &str, v: Value) {
            self.owners.insert(id.into(), v);
        }

        pub(crate) fn paths(&self) -> Vec<String> {
            self.paths.lock().unwrap().clone()
        }
    }

    fn query_value(query: Option<&str>, key: &str) -> Option<String> {
        query?.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            // カンマは区切りとして送られることも、%2C になることもある
            (k == key).then(|| v.replace("%2C", ","))
        })
    }

    async fn handle(State(fake): State<Arc<FakeHubSpot>>, req: Request<Body>) -> Response {
        let (parts, body) = req.into_parts();
        let bytes = to_bytes(body, 1 << 20).await.unwrap_or_default();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let path = parts.uri.path().to_string();
        let query = parts.uri.query().map(str::to_string);
        fake.paths.lock().unwrap().push(path.clone());
        let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
        let out = match seg.as_slice() {
            // GET /crm/v3/objects/{object}/{id}?properties=..&associations=contacts,companies
            ["crm", "v3", "objects", object, id] => {
                let props = fake
                    .objects
                    .get(*object)
                    .and_then(|m| m.get(*id))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let mut v = json!({ "id": id, "properties": props });
                if let Some(to_types) = query_value(query.as_deref(), "associations") {
                    let mut assoc = serde_json::Map::new();
                    for to in to_types.split(',') {
                        let tos = fake
                            .assoc
                            .get(&((*object).to_string(), to.to_string()))
                            .and_then(|m| m.get(*id))
                            .cloned()
                            .unwrap_or_default();
                        assoc.insert(
                            to.to_string(),
                            json!({ "results": tos.iter().map(|t| json!({ "id": t })).collect::<Vec<_>>() }),
                        );
                    }
                    v["associations"] = Value::Object(assoc);
                }
                v
            }
            // POST /crm/v3/objects/{object}/batch/read
            ["crm", "v3", "objects", object, "batch", "read"] => {
                let map = fake.objects.get(*object);
                let results: Vec<Value> = body
                    .get("inputs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|i| i.get("id").and_then(Value::as_str))
                    .filter_map(|id| {
                        map.and_then(|m| m.get(id))
                            .map(|p| json!({ "id": id, "properties": p }))
                    })
                    .collect();
                json!({ "results": results })
            }
            // POST /crm/v4/associations/{from}/{to}/batch/read (結び付きの無い id は errors に入る)
            ["crm", "v4", "associations", from, to, "batch", "read"] => {
                let map = fake.assoc.get(&((*from).to_string(), (*to).to_string()));
                let (mut results, mut errors) = (vec![], vec![]);
                for id in body["inputs"].as_array().into_iter().flatten() {
                    let id = id["id"].as_str().unwrap_or_default();
                    match map.and_then(|m| m.get(id)).filter(|t| !t.is_empty()) {
                        Some(tos) => results.push(json!({
                            "from": { "id": id },
                            "to": tos.iter().map(|t| json!({ "toObjectId": t })).collect::<Vec<_>>(),
                        })),
                        None => errors.push(json!({
                            "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                            "context": { "fromObjectId": [id] },
                        })),
                    }
                }
                json!({ "results": results, "errors": errors })
            }
            // GET /crm/v4/objects/{from}/{id}/associations/{to}
            ["crm", "v4", "objects", from, id, "associations", to] => {
                let tos = fake
                    .assoc
                    .get(&((*from).to_string(), (*to).to_string()))
                    .and_then(|m| m.get(*id))
                    .cloned()
                    .unwrap_or_default();
                json!({ "results": tos.iter().map(|t| json!({ "toObjectId": t })).collect::<Vec<_>>() })
            }
            // GET /crm/v3/owners/{id}
            ["crm", "v3", "owners", id] => match fake.owners.get(*id) {
                Some(v) => v.clone(),
                None => json!({ "message": "not found" }),
            },
            _ => json!({ "message": "偽の HubSpot に無い道" }),
        };
        let status = if out.get("message").is_some() {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::OK
        };
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(out.to_string()))
            .unwrap()
    }

    /// 偽 HubSpot を立てて、そこへ向けたクライアントを返す。
    pub(crate) async fn start(fake: FakeHubSpot) -> (Arc<FakeHubSpot>, HubSpotClient) {
        let fake = Arc::new(fake);
        let app = Router::new().fallback(handle).with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let opts = ClientOptions {
            timeout: Duration::from_secs(5),
            max_retries: 0,
            retry_base_delay: Duration::from_millis(1),
            search_min_interval: Duration::ZERO,
            rate_limited_min_wait: Duration::from_millis(1),
        };
        let client = HubSpotClient::new("tok".into(), &format!("http://{addr}"), opts).unwrap();
        (fake, client)
    }
}

#[test]
fn hubspotに載らない媒体に入れた記録があれば掲載0件で止めずに次へ進める() {
    let mut aidem = post_row("p1", "posted", "public", "");
    aidem.medium = "aidem".into();
    aidem.media_ref = "https://example.com/job/1".into();
    let mut voided = post_row("p2", "posted", "public", "");
    voided.medium = "jmty".into();
    let undo = post_row("p3", "voided", "", "p2");
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開終了")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED)],
                posts: vec![aidem, voided, undo],
            }),
        ),
    );
    let d = &out[0];
    let f = field(d, "掲載中の求人");
    // 取り消した記録は数えない
    assert_eq!(
        f.current.as_deref(),
        Some("HubSpot では 0 件・アイデム／ジモティーに公開した記録 1 件")
    );
    // この 2 媒体は自動の見張りが無い。見張りが続くとは書かない
    let next = f.proposed.as_deref().unwrap_or_default();
    assert!(next.contains("求人出稿完了"), "{next}");
    assert!(next.contains("自動の見張りがありません"), "{next}");
    assert!(next.contains("お客様に知らせ"), "{next}");
    assert!(!next.contains("見張りが続きます"), "{next}");
    assert_eq!(d.title, "初稿・転載案・掲載の動き（すべて進んでいます）");
    assert!(
        d.warnings.iter().any(|w| w.contains("仮の決め")),
        "{:?}",
        d.warnings
    );
    assert!(
        !d.warnings.iter().any(|w| w.contains("掲載が 0 件")),
        "{:?}",
        d.warnings
    );
}

#[test]
fn hubspotに載る媒体だけに入れたなら今までどおり掲載0件の印を出す() {
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開終了")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED)],
                posts: vec![post_row("p1", "posted", "public", "")],
            }),
        ),
    );
    let d = &out[0];
    assert_eq!(
        field(d, "掲載中の求人").current.as_deref(),
        Some("0 件（求人 1 件）")
    );
    assert!(
        d.warnings.iter().any(|w| w.contains("掲載が 0 件")),
        "{:?}",
        d.warnings
    );
}

#[test]
fn 非公開で入れただけでは掲載まで済んだことにしない() {
    let mut aidem = post_row("p1", "posted", "private", "");
    aidem.medium = "aidem".into();
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開終了")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED)],
                posts: vec![aidem],
            }),
        ),
    );
    let d = &out[0];
    let put = field(d, "媒体に入れる");
    assert_eq!(
        put.current.as_deref(),
        Some("非公開で入れた記録だけが 1 件")
    );
    assert!(put.proposed.as_deref().is_some_and(
        |p| p.contains("非公開の記録が 1 件残っています") && p.contains("公開した記録")
    ));
    // 非公開の記録では、掲載中の段も進めない
    let live = field(d, "掲載中の求人");
    assert!(
        !live
            .current
            .as_deref()
            .unwrap_or_default()
            .contains("アイデム"),
        "{:?}",
        live.current
    );
    assert!(!d.title.contains("すべて進んでいます"), "{}", d.title);
}

#[test]
fn 自動で用意しただけの案は確認の数に入れない() {
    let mut auto = draft_row("");
    auto.medium = "jmty".into();
    auto.updated_by = crate::handlers::job_copy_live::transfer::AUTO_BY.into();
    // 人が確認した AirWork と、自動で用意しただけのジモティー
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開中")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED), auto.clone()],
                posts: vec![post_row("p1", "posted", "public", "")],
            }),
        ),
    );
    let d = &out[0];
    let check = field(d, "確認");
    assert!(
        check
            .current
            .as_deref()
            .unwrap_or_default()
            .starts_with("確認済み"),
        "{:?}",
        check.current
    );
    assert!(field(d, "転載案")
        .current
        .as_deref()
        .unwrap_or_default()
        .contains("自動で用意しただけの案 1 案"));
    // 自動で用意した案だけなら、使う媒体を選ぶまで確認は済まない
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開前")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![auto.clone()],
                posts: vec![],
            }),
        ),
    );
    let check = field(&out[0], "確認");
    assert!(
        check
            .current
            .as_deref()
            .unwrap_or_default()
            .contains("まだ使う媒体を選んでいません"),
        "{:?}",
        check.current
    );
    // 人が入れた記録のある媒体の案は、自動で用意した案でも数える
    let mut posted = post_row("p2", "posted", "public", "");
    posted.medium = "jmty".into();
    let out = assemble(
        &task(),
        &inputs(
            vec![listing("1001", "公開前")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![auto],
                posts: vec![posted],
            }),
        ),
    );
    assert_eq!(field(&out[0], "確認").current.as_deref(), Some("未確認"));
}

#[test]
fn 直した案が本文に入っていなければ転載案を作らずそう出す() {
    let mut l = listing("1001", "公開前");
    l.draft_not_in_body = true;
    let out = assemble(
        &task(),
        &inputs(
            vec![l],
            Some(vec![run("done")]),
            Some(TransferRows::default()),
        ),
    );
    let d = &out[0];
    let f = field(d, "転載案");
    assert!(
        f.current
            .as_deref()
            .unwrap_or_default()
            .contains("直した案がまだ求人票の本文に入っていません"),
        "{:?}",
        f.current
    );
    assert!(f
        .proposed
        .as_deref()
        .unwrap_or_default()
        .contains("転載案は作りません"));
    assert!(d
        .warnings
        .iter()
        .any(|w| w.contains("直した案がまだ求人票の本文に入っていません")));
}

#[test]
fn 別の求人が掲載中でも非公開で入れた記録は済みにしない() {
    let mut aidem = post_row("p1", "posted", "private", "");
    aidem.medium = "aidem".into();
    let mut air = post_row("p2", "posted", "private", "");
    air.listing_id = "1001".into();
    let out = assemble(
        &task(),
        &inputs(
            // 同じ案件の別の求人が HubSpot で掲載中
            vec![listing("1001", "公開前"), listing("1002", "公開中")],
            Some(vec![run("done")]),
            Some(TransferRows {
                drafts: vec![draft_row(CONFIRMED)],
                posts: vec![aidem, air],
            }),
        ),
    );
    let d = &out[0];
    let put = field(d, "媒体に入れる");
    assert_eq!(
        put.current.as_deref(),
        Some("非公開で入れた記録だけが 2 件")
    );
    assert!(!d.title.contains("すべて進んでいます"), "{}", d.title);
}

#[test]
fn 画像だけが違う案は画像を比べていないと出す() {
    let mut l = listing("1001", "公開前");
    l.draft_images_differ = true;
    let out = assemble(
        &task(),
        &inputs(
            vec![l],
            Some(vec![run("done")]),
            Some(TransferRows::default()),
        ),
    );
    assert!(
        out[0]
            .warnings
            .iter()
            .any(|w| w.contains("画像は比べていません")),
        "{:?}",
        out[0].warnings
    );
}
