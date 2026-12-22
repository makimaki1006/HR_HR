use super::*;
use crate::handlers::job_copy_live::recent_changes::StatusStep;

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}
fn step(time: &str, value: &str) -> StatusStep {
    StatusStep {
        at: at(time),
        value: value.into(),
    }
}
fn log(id: &str, deal: &str, before: Option<StatusStep>, steps: Vec<StatusStep>) -> StatusLog {
    StatusLog {
        id: id.into(),
        deals: vec![ChangedDeal {
            id: deal.into(),
            name: Some(format!("合成案件{deal}")),
            company: Some("合成事業所".into()),
        }],
        before,
        steps,
    }
}
/// (求人, 媒体の項目, 状態, 最後に見た日, 案件)
fn rows(items: &[(&str, &str, &str, &str, &str)]) -> Vec<Listing> {
    items
        .iter()
        .map(|(id, media, status, seen, deal)| {
            let record: Record = serde_json::from_value(json!({"id":id,"properties":{
                "hs_name":format!("合成求人{id}"), *media:format!("m{id}"),
                "kyuujin_status":status, "saishuu_csv_kenshutsu_bi":seen}}))
            .unwrap();
            let mut row = listing(&record).unwrap();
            row.deal_ids = vec![(*deal).to_owned()];
            row
        })
        .collect()
}
const NOW: &str = "2026-10-20T03:00:00Z";
fn run(records: &[Listing], logs: &[StatusLog]) -> ListingMoves {
    // 索引は集計より古い（動いた求人は集計の状態を使う）。
    compute(
        records,
        at("2026-10-19T00:00:00Z"),
        logs,
        at("2026-10-20T00:00:00Z"),
        |_| true,
        |deal| deal != "closed",
        at(NOW),
    )
}
const HRH: &str = "id_hrhakkaa";
const AW: &str = "id_airwork";

#[test]
fn an_end_is_pending_then_confirmed_and_a_return_cancels_it() {
    let records = rows(&[
        ("1", HRH, "公開中", "2026-10-19", "A"),
        ("2", HRH, "公開終了", "2026-10-10", "A"),
        ("3", HRH, "公開終了", "2026-10-16", "A"),
        ("4", HRH, "公開中", "2026-10-19", "A"),
        ("5", HRH, "公開中", "2026-10-19", "A"),
        ("6", HRH, "公開中", "2026-10-19", "A"),
    ]);
    let live = |t| Some(step(t, "公開中"));
    let moves = run(
        &records,
        &[
            log(
                "2",
                "A",
                live("2026-09-01T00:00:00Z"),
                vec![step("2026-10-16T00:00:00Z", "公開終了")],
            ),
            log(
                "3",
                "A",
                live("2026-09-01T00:00:00Z"),
                vec![step("2026-10-19T00:00:00Z", "公開終了")],
            ),
            // 終了と出た翌日に戻った。
            log(
                "4",
                "A",
                live("2026-09-01T00:00:00Z"),
                vec![
                    step("2026-10-15T00:00:00Z", "公開終了"),
                    step("2026-10-16T00:00:00Z", "公開中"),
                ],
            ),
            // 1 か月以上前に終わり、また公開した。
            log(
                "5",
                "A",
                Some(step("2026-09-01T00:00:00Z", "公開終了")),
                vec![step("2026-10-18T00:00:00Z", "公開中")],
            ),
            log("6", "A", None, vec![step("2026-10-17T00:00:00Z", "公開中")]),
        ],
    );
    let state = |rows: &[ListingMove]| {
        rows.iter()
            .map(|r| (r.id.clone(), r.end_state, r.first_seen))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        state(&moves.ended),
        [
            ("3".into(), Some(ListingEndState::Pending), false),
            ("2".into(), Some(ListingEndState::Confirmed), false)
        ]
    );
    assert_eq!(state(&moves.returned), [("4".into(), None, false)]);
    assert_eq!(
        moves.returned[0]
            .steps
            .iter()
            .map(|s| s.label.as_str())
            .collect::<Vec<_>>(),
        ["掲載中", "掲載終了", "掲載中"]
    );
    assert_eq!(
        state(&moves.published),
        [("5".into(), None, false), ("6".into(), None, true)]
    );
    assert!(
        moves.zero_deals.is_empty(),
        "案件 A には公開中の求人が残っている"
    );
}

#[test]
fn a_deal_with_no_live_listing_left_is_listed_only_while_under_contract() {
    // 索引ではまだ公開中でも、新しい集計で終わっていれば 0 件とみなす。
    let records = rows(&[
        ("1", HRH, "公開中", "2026-10-19", "A"),
        ("2", HRH, "公開中", "2026-10-19", "closed"),
        ("3", HRH, "公開中", "2026-10-19", "B"),
        ("4", HRH, "公開中", "2026-10-19", "B"),
        ("5", HRH, "公開終了", "2026-10-01", "C"),
    ]);
    let ended = |id: &str, deal: &str| {
        log(
            id,
            deal,
            Some(step("2026-09-01T00:00:00Z", "公開中")),
            vec![step("2026-10-19T00:00:00Z", "公開終了")],
        )
    };
    let moves = run(
        &records,
        &[ended("1", "A"), ended("2", "closed"), ended("3", "B")],
    );
    let zero: Vec<_> = moves
        .zero_deals
        .iter()
        .map(|z| (z.deal.id.as_str(), z.end_state, z.ended))
        .collect();
    // B は 1 件残る。C は直近7日に動いていない。
    assert_eq!(zero, [("A", ListingEndState::Pending, 1)]);
}

#[test]
fn a_stopped_source_is_unknown_and_never_confirms_an_end() {
    let records = rows(&[
        ("1", AW, "公開終了", "2026-10-10", "A"),
        ("2", AW, "公開中", "2026-10-15", "A"),
        ("3", HRH, "公開中", "2026-10-20", "A"),
        ("4", HRH, "公開中", "2026-10-13", "A"),
    ]);
    let moves = run(
        &records,
        &[log(
            "1",
            "A",
            Some(step("2026-09-01T00:00:00Z", "公開中")),
            vec![step("2026-10-15T00:00:00Z", "公開終了")],
        )],
    );
    assert_eq!(moves.ended[0].end_state, Some(ListingEndState::Unknown));
    let source = |i: usize| {
        (
            moves.sources[i].media.as_str(),
            moves.sources[i].state.as_str(),
            moves.sources[i].last_seen.as_deref(),
            moves.sources[i].live,
            moves.sources[i].unseen,
        )
    };
    assert_eq!(source(0), ("hrh", "ok", Some("2026-10-20"), Some(2), 1));
    assert_eq!(
        source(1),
        ("airwork", "stopped", Some("2026-10-15"), Some(1), 0)
    );
}

#[test]
fn sheet_media_without_a_fetch_are_unknown() {
    let today = NaiveDate::from_ymd_opt(2026, 10, 20).unwrap();
    let cells = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let failed = cells(&["2026-10-20 08:14", "", "", "取得できない"]);
    let old = cells(&["取得日時", "2026-10-12 06:01"]);
    let good = cells(&["2026-10-20 06:01", "合成社", "123", "掲載中"]);
    let login = cells(&["2026-10-20 07:31", "合成社", "", "ログインで止まっている"]);
    let of = |row: Option<&[String]>, source: Option<&[String]>| {
        let s = sheet_source("jobgear", row, source, today);
        (s.state, s.last_seen)
    };
    assert_eq!(of(None, None), ("stopped".into(), None));
    assert_eq!(of(Some(&failed), None), ("stopped".into(), None));
    assert_eq!(
        of(Some(&failed), Some(&old)),
        ("stopped".into(), Some("2026-10-12".into()))
    );
    assert_eq!(
        of(Some(&good), None),
        ("not_tracked".into(), Some("2026-10-20".into()))
    );
    assert_eq!(
        of(Some(&login), None).0,
        "not_tracked",
        "1 社だけログインできない日"
    );
}
