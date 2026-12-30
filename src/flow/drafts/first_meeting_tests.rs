//! 初回 MTG の会議と案内の試験。会社・人・URL は架空。

use std::sync::Mutex;

use super::super::listing_status::tests::{fake, task};
use super::*;
use crate::flow::zoom_meeting::{CreatedMeeting, MeetingFuture};

#[derive(Default)]
struct FakeZoom(Mutex<Vec<MeetingRequest>>);

impl MeetingCreator for FakeZoom {
    fn create_or_find<'a>(
        &'a self,
        req: &'a MeetingRequest,
    ) -> MeetingFuture<'a, Result<CreatedMeeting, MeetingError>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(req.clone());
            Ok(CreatedMeeting {
                id: "1".into(),
                join_url: "https://example.zoom.us/j/1".into(),
            })
        })
    }
}

fn record(kind: &str, value: &str) -> FlowRecordValue {
    FlowRecordValue {
        deal_id: "9001".into(),
        kind: kind.into(),
        sub_id: String::new(),
        value: value.into(),
        by: "cs@example.com".into(),
        at: "2026-12-15T01:00:00Z".into(),
    }
}

/// 今は 2026-12-15 10:00 (`DraftCtx::for_test`)
async fn ctx(records: Vec<FlowRecordValue>) -> DraftCtx {
    let mut f = fake::FakeHubSpot::default();
    f.object("deals", "9001", json!({"consultant": "77"}));
    f.link("deals", "companies", "9001", &["5"]);
    f.link("deals", "contacts", "9001", &["6"]);
    f.object("companies", "5", json!({"name": "架空製作所"}));
    f.object("contacts", "6", json!({"email": "hr@example.com"}));
    f.owner(
        "77",
        json!({"lastName": "架空", "firstName": "担当", "email": "cs@example.com"}),
    );
    let (_, client) = fake::start(f).await;
    let mut c = DraftCtx::for_test(Some(Arc::new(client)), None);
    c.records = records;
    c
}

fn drafter(mode: FlowSwitchMode) -> (FirstMeeting, Arc<FakeZoom>) {
    let zoom = Arc::new(FakeZoom::default());
    let d = FirstMeeting {
        creator: Some(zoom.clone()),
        mode: Some(mode),
    };
    (d, zoom)
}

#[tokio::test]
async fn 日時を入れると会議の案と案内の文が出る() {
    let (d, zoom) = drafter(FlowSwitchMode::Off);
    let none = d.build(&task(), &ctx(vec![]).await).await.unwrap();
    assert_eq!(none.len(), 1, "日時がまだなら案は出さない");

    let c = ctx(vec![
        record(FIRST_MTG_AT, "2026-12-22T14:00"),
        record(FIRST_MTG_DATE, "2026-12-21"),
    ])
    .await;
    let out = d.build(&task(), &c).await.unwrap();
    super::super::build::check(&task(), &out).unwrap();
    assert!(out[0].warnings.iter().any(|w| w.contains("日が違います")));
    assert_eq!(out[1].id, "zoom@2026-12-22T14:00");
    let send = &out[1].would_send[0];
    assert!(
        send.summary.contains("12月22日（火）14:00 から 60 分"),
        "{}",
        send.summary
    );
    // ホストのメールは画面に返さない
    assert!(!serde_json::to_string(&out[1])
        .unwrap()
        .contains("cs@example.com"));
    let body = out[2].body_text.as_deref().unwrap();
    assert!(
        body.contains("架空製作所") && body.contains(URL_BLANK),
        "{body}"
    );
    assert!(!body.contains('{'), "埋まっていない所がある: {body}");
    assert_eq!(out[2].mail.as_ref().unwrap().to, ["hr@example.com"]);

    // off のままなら、押しても Zoom を呼ばない
    let r = d.send(&task(), &out[1], send, &c).await;
    assert!(matches!(r, SendOutcome::Failed(_)), "{r:?}");
    assert!(zoom.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn 押したときだけ担当をホストに作り_過ぎた日時では作らない() {
    let (d, zoom) = drafter(FlowSwitchMode::Button);
    let c = ctx(vec![record(FIRST_MTG_AT, "2026-12-22T14:00")]).await;
    let out = d.build(&task(), &c).await.unwrap();
    let r = d.send(&task(), &out[1], &out[1].would_send[0], &c).await;
    assert_eq!(r, SendOutcome::Done("https://example.zoom.us/j/1".into()));
    {
        let made = zoom.0.lock().unwrap();
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].host_email, "cs@example.com");
        assert_eq!(made[0].start.to_rfc3339(), "2026-12-22T14:00:00+09:00");
    }
    // 作った URL は案内の文に入る
    let input = Inputs {
        at: date_time("2026-12-22T14:00"),
        body: "{会議URL}".into(),
        ..Default::default()
    };
    let off = || FlowSwitch {
        name: CREATE_ZOOM.name.into(),
        mode: FlowSwitchMode::Off,
    };
    let out = assemble(
        &task(),
        &input,
        Some("https://example.zoom.us/j/1"),
        off(),
        c.now,
    );
    assert_eq!(
        out[2].body_text.as_deref(),
        Some("https://example.zoom.us/j/1")
    );
    // 管理者が URL を入れずに「できていた」とした結果は、URL として使わない
    let settled = assemble(&task(), &input, Some("管理者が確かめました"), off(), c.now);
    assert_eq!(settled[1].body_text, None);
    assert_eq!(settled[2].body_text.as_deref(), Some(URL_BLANK));
    assert!(settled[2].warnings.iter().any(|w| w.contains("URL がまだ")));
    // コンサル担当が読めなければ会議の案は無い
    assert!(out[1].would_send.is_empty());

    let c = ctx(vec![record(FIRST_MTG_AT, "2026-12-15T09:00")]).await;
    let out = d.build(&task(), &c).await.unwrap();
    assert!(out[1].would_send.is_empty());
    assert!(out[1].warnings.iter().any(|w| w.contains("過ぎている")));
}

#[test]
fn 会議のスイッチは既定で開かない() {
    assert_eq!(CREATE_ZOOM.mode_from(None), FlowSwitchMode::Off);
    assert_eq!(
        CREATE_ZOOM.mode_from(Some("button")),
        FlowSwitchMode::Button
    );
    assert_eq!(CREATE_ZOOM.mode_from(Some("auto")), FlowSwitchMode::Off);
}
