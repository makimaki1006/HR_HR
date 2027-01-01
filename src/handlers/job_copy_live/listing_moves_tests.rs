use super::*;

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(&format!("2026-{text}:00:00Z"))
        .unwrap()
        .with_timezone(&Utc)
}
/// ("10-16T00", "公開終了") の並び。
fn steps(items: &[(&str, &str)]) -> Vec<StatusStep> {
    items
        .iter()
        .map(|(t, v)| StatusStep {
            at: at(t),
            value: (*v).into(),
        })
        .collect()
}
fn log(id: &str, before: &[(&str, &str)], after: &[(&str, &str)]) -> StatusLog {
    StatusLog {
        id: id.into(),
        before: steps(before),
        steps: steps(after),
        vanished: Some(true),
    }
}
/// 媒体の記録に終了と書いてあった求人。
fn stated(id: &str, after: &[(&str, &str)]) -> StatusLog {
    StatusLog {
        vanished: Some(false),
        ..log(id, LONG_LIVE, after)
    }
}
const HRH: &str = "id_hrhakkaa";
const AW: &str = "id_airwork";
/// (求人, 媒体の項目, 状態, 最後に見た日, 案件)。AirWork のアカウントは案件ごとに別。
fn rows(items: &[(&str, &str, &str, &str, &str)]) -> Vec<Listing> {
    items
        .iter()
        .map(|(id, media, status, seen, deal)| {
            let record: Record = serde_json::from_value(json!({"id":id,"properties":{
                "hs_name":format!("合成求人{id}"), *media:format!("m{id}"),
                "airwork_account_login_id":format!("account-{deal}"),
                "kyuujin_status":status, "saishuu_csv_kenshutsu_bi":seen}}))
            .unwrap();
            let mut row = listing(&record).unwrap();
            row.deal_ids = vec![(*deal).to_owned()];
            row
        })
        .collect()
}
fn deals() -> Vec<Deal> {
    ["A", "B", "C", "closed"]
        .map(|id| Deal {
            id: id.into(),
            name: Some(format!("合成案件{id}")),
            pipeline: Some("21596025".into()),
            // 解約済（充足）
            stage: (id == "closed").then(|| "90598807".into()),
            ..Default::default()
        })
        .into()
}
fn companies() -> home::CompanyMap {
    let mut map = home::CompanyMap::default();
    for deal in deals() {
        map.deal_company.insert(deal.id.clone(), deal.id.clone());
        map.names.insert(
            deal.id.clone(),
            Some(format!("株式会社 合成事業所{}", deal.id)),
        );
        map.deal_info.insert(
            deal.id.clone(),
            home::DealInfo {
                name: deal.name.clone(),
                stage_label: None,
                active: deal.id != "closed",
                created_at: None,
            },
        );
    }
    map
}
/// 今は 10/20 12:00（日本時間）。索引は集計より古い（動いた求人は集計の状態を使う）。
struct Case<'a> {
    records: &'a [Listing],
    logs: &'a [StatusLog],
    companies: Option<&'a home::CompanyMap>,
    sheets: Sheets,
    pages: Pages,
    index_at: &'a str,
    owner: &'a str,
}
impl Case<'_> {
    fn run(self) -> ListingMoves {
        // ほかの担当の求人。どちらの媒体も今日まで取れている。
        let mut records = rows(&[
            ("901", HRH, "公開中", "2026-10-20", "other"),
            ("902", AW, "公開中", "2026-10-20", "other"),
        ]);
        records.extend(self.records.iter().cloned());
        compute(
            &Input {
                records: &records,
                deals: &deals(),
                index_at: at(self.index_at),
                logs: self.logs,
                logs_at: at("10-20T00"),
                companies: self.companies,
                sheets: &self.sheets,
                pages: &self.pages,
                now: at("10-20T03"),
            },
            |deal| self.owner.is_empty() || self.owner == deal,
        )
    }
}
fn case<'a>(
    records: &'a [Listing],
    logs: &'a [StatusLog],
    companies: &'a home::CompanyMap,
) -> Case<'a> {
    Case {
        records,
        logs,
        companies: Some(companies),
        sheets: vec![],
        pages: Pages::new("checking"),
        index_at: "10-19T00",
        owner: "",
    }
}
fn ids(rows: &[ListingMove]) -> Vec<&str> {
    rows.iter().map(|r| r.id.as_str()).collect()
}
const LONG_LIVE: &[(&str, &str)] = &[("09-01T00", "公開中")];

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
    let logs = [
        log("2", LONG_LIVE, &[("10-16T00", "公開終了")]),
        log("3", LONG_LIVE, &[("10-19T00", "公開終了")]),
        log(
            "4",
            LONG_LIVE,
            &[("10-15T00", "公開終了"), ("10-16T00", "公開中")],
        ),
        // 1 か月以上前に終わり、また公開した。
        log("5", &[("09-01T00", "公開終了")], &[("10-18T00", "公開中")]),
        log("6", &[], &[("10-17T00", "公開中")]),
    ];
    let moves = case(&records, &logs, &companies()).run();
    assert_eq!(
        moves
            .ended
            .iter()
            .map(|r| (r.id.as_str(), r.end_state))
            .collect::<Vec<_>>(),
        [
            ("3", Some(ListingEndState::Pending)),
            ("2", Some(ListingEndState::Confirmed))
        ]
    );
    assert_eq!(ids(&moves.returned), ["4"]);
    assert_eq!(
        moves
            .published
            .iter()
            .map(|r| (r.id.as_str(), r.first_seen))
            .collect::<Vec<_>>(),
        [("5", false), ("6", true)]
    );
    assert_eq!(moves.zero_deals.unwrap(), [], "公開中の求人が残っている");
    assert!(!moves.zero_unknown);
}

#[test]
fn a_move_through_before_publication_is_not_lost() {
    let k = |before, after| {
        let log = log("1", before, after);
        kind(&log.before.iter().chain(&log.steps).collect::<Vec<_>>())
    };
    // 公開中 → 公開前 → 公開終了 は終了。
    assert_eq!(
        k(
            LONG_LIVE,
            &[("10-15T00", "公開前"), ("10-16T00", "公開終了")]
        ),
        Kind::Ended(at("10-16T00"))
    );
    // 公開終了 → 公開前 → 公開中（14日以内）は戻り。
    assert_eq!(
        k(
            &[("09-01T00", "公開中"), ("10-10T00", "公開終了")],
            &[("10-15T00", "公開前"), ("10-16T00", "公開中")]
        ),
        Kind::Returned
    );
    // 終わったあと公開前に直しても、終わったことは残す。
    assert_eq!(
        k(
            LONG_LIVE,
            &[("10-15T00", "公開終了"), ("10-16T00", "公開前")]
        ),
        Kind::Ended(at("10-15T00"))
    );
    assert_eq!(
        k(LONG_LIVE, &[("10-15T00", "公開前")]),
        Kind::Left(at("10-15T00"))
    );
    // 初めての公開・一度も公開していない求人の終了。
    assert_eq!(
        k(&[("10-01T00", "公開前")], &[("10-16T00", "公開中")]),
        Kind::Published
    );
    assert_eq!(
        k(&[("10-01T00", "公開前")], &[("10-16T00", "公開終了")]),
        Kind::Other
    );
}

#[test]
fn a_stopped_airwork_account_is_unknown_even_while_other_accounts_are_fetched() {
    // 案件 A のアカウントだけ 10/15 で止まり、B は今日も取れている。
    let records = rows(&[
        ("1", AW, "公開終了", "2026-10-10", "A"),
        ("2", AW, "公開中", "2026-10-15", "A"),
        ("3", AW, "公開中", "2026-10-20", "B"),
        ("4", AW, "公開終了", "2026-10-15", "B"),
    ]);
    let logs = [
        log("1", LONG_LIVE, &[("10-15T00", "公開終了")]),
        log("4", LONG_LIVE, &[("10-15T00", "公開終了")]),
    ];
    let map = companies();
    let run = |owner| {
        let moves = Case {
            owner,
            ..case(&records, &logs, &map)
        }
        .run();
        let s = &moves.sources[1];
        (
            moves
                .ended
                .iter()
                .map(|r| r.end_state.unwrap())
                .collect::<Vec<_>>(),
            moves.zero_unknown,
            (
                s.state.clone(),
                s.accounts,
                s.stopped,
                s.last_seen.clone(),
                s.stopped_last_seen.clone(),
            ),
        )
    };
    let day = |d: &str| Some(d.to_owned());
    assert_eq!(
        run("A"),
        (
            vec![ListingEndState::Unknown],
            true,
            (
                "stopped".into(),
                Some(1),
                1,
                day("2026-10-15"),
                day("2026-10-15")
            )
        )
    );
    assert_eq!(
        run("B"),
        (
            vec![ListingEndState::Confirmed],
            false,
            ("ok".into(), Some(1), 0, day("2026-10-20"), None)
        )
    );
    let (_, unknown, source) = run("");
    assert!(unknown);
    assert_eq!(
        source,
        (
            "partial".into(),
            Some(2),
            1,
            day("2026-10-20"),
            day("2026-10-15")
        )
    );
}

/// HRハッカーは、変わった求人が無い間は見た日が進まないので、7 日までは止まったと言わない。今日は 10/20。
#[test]
fn hrhacker_is_stopped_only_after_seven_days() {
    for (media, at, seen, state, end) in [
        (HRH, 0, "2026-10-13", "ok", ListingEndState::Pending),
        (HRH, 0, "2026-10-12", "stopped", ListingEndState::Unknown),
        (AW, 1, "2026-10-17", "ok", ListingEndState::Confirmed),
        (AW, 1, "2026-10-16", "stopped", ListingEndState::Confirmed),
    ] {
        let records = rows(&[
            ("1", media, "公開終了", seen, "A"),
            ("2", media, "公開中", seen, "A"),
        ]);
        let logs = [log("1", LONG_LIVE, &[("10-15T00", "公開終了")])];
        let map = companies();
        let moves = case(&records, &logs, &map).run();
        assert_eq!(moves.sources[at].state, state, "{media} {seen}");
        assert_eq!(moves.zero_unknown, state == "stopped", "{media} {seen}");
        assert_eq!(moves.ended[0].end_state, Some(end), "{media} {seen}");
    }
}

#[test]
fn a_stop_counts_for_an_active_deal_without_live_listings() {
    let state = |deal: &str, seen: &str| {
        let records = rows(&[
            ("1", AW, "公開終了", seen, deal),
            ("2", AW, "公開中", "2026-10-20", "B"),
            ("3", HRH, "公開中", "2026-10-20", "B"),
        ]);
        let map = companies();
        let moves = Case {
            owner: deal,
            ..case(&records, &[], &map)
        }
        .run();
        moves.zero_unknown
    };
    assert!(
        state("A", "2026-10-12"),
        "公開中が無くても、新しい掲載は見えていない"
    );
    assert!(!state("A", "2026-10-19"));
    // 30日より前から取っていないアカウント・契約が終わった案件は、使っていないとみなす。
    assert!(!state("A", "2026-09-01"));
    assert!(!state("closed", "2026-10-12"));
}

#[test]
fn zero_deals_are_limited_to_active_deals_and_name_other_media() {
    let records = rows(&[
        ("1", HRH, "公開終了", "2026-10-19", "A"),
        ("2", HRH, "公開終了", "2026-10-19", "closed"),
        ("3", HRH, "公開終了", "2026-10-19", "B"),
        ("4", HRH, "公開中", "2026-10-19", "B"),
        ("5", HRH, "公開終了", "2026-10-19", "C"),
    ]);
    let logs = ["1", "2", "3", "5"].map(|id| log(id, LONG_LIVE, &[("10-19T00", "公開終了")]));
    let map = companies();
    let bruru = sheet_media(
        "bruru",
        &[
            sheet_row(&["2026-10-20 06:01", "(株)合成事業所Ｃ", "1", "公開中"]),
            sheet_row(&["2026-10-20 06:01", "合成事業所A", "2", "受付終了"]),
        ],
        None,
        today(),
    );
    let zero = Case {
        sheets: vec![bruru],
        ..case(&records, &logs, &map)
    }
    .run()
    .zero_deals
    .unwrap();
    // B は 1 件残る。C は、案件に結び付かない媒体に同じ会社名の掲載がある。
    assert_eq!(
        zero.iter()
            .map(|z| (z.deal.id.as_str(), z.end_state, z.elsewhere.clone()))
            .collect::<Vec<_>>(),
        [
            ("A", ListingEndState::Pending, vec![]),
            ("C", ListingEndState::Pending, vec!["bruru".to_owned()])
        ]
    );
    // 契約中かがまだ分からない間は、0 件の案件を出さない。
    let waiting = Case {
        companies: None,
        ..case(&records, &logs, &map)
    }
    .run();
    assert_eq!(waiting.zero_deals, None);
    assert_eq!(waiting.ended.len(), 3);
}

/// 終わった求人の代わりに別の求人を載せても、索引は最大 6 時間それを知らない。
/// 索引がまだ「公開中」と言う間は 0 件と言わず、索引を作り直したら、本当に 0 件の案件だけを出す。
#[test]
fn a_replaced_listing_is_not_a_zero_deal_and_a_real_zero_appears_with_the_new_index() {
    let logs = [
        log("1", LONG_LIVE, &[("10-19T06", "公開終了")]),
        log("2", LONG_LIVE, &[("10-19T06", "公開終了")]),
        log("3", &[], &[("10-19T06", "公開中")]),
    ];
    let map = companies();
    let zero = |records: &[Listing], index_at| {
        let moves = Case {
            index_at,
            ..case(records, &logs, &map)
        }
        .run();
        let deals: Vec<_> = moves.zero_deals.unwrap();
        let deals = deals.into_iter().map(|z| z.deal.id).collect::<Vec<_>>();
        assert_eq!(moves.ended.len(), 2, "終わった求人の一覧には、すぐ出す");
        deals
    };
    // 古い索引: A の新しい求人 3 はまだ無い。A も B も、終わる前のまま。
    let old = rows(&[
        ("1", HRH, "公開中", "2026-10-18", "A"),
        ("2", HRH, "公開中", "2026-10-18", "B"),
    ]);
    assert_eq!(zero(&old, "10-19T00"), [""; 0]);
    // 作り直した索引: A には 3 があり、B には無い。集計より古くても新しくても同じ。
    let new = rows(&[
        ("1", HRH, "公開終了", "2026-10-19", "A"),
        ("2", HRH, "公開終了", "2026-10-19", "B"),
        ("3", HRH, "公開中", "2026-10-19", "A"),
    ]);
    for index_at in ["10-19T12", "10-20T02"] {
        assert_eq!(zero(&new, index_at), ["B"], "{index_at}");
    }
}

#[test]
fn a_move_older_than_the_index_is_dropped_when_they_disagree() {
    // 集計のあとに作り直した索引では、もう公開中。
    let records = rows(&[("1", HRH, "公開中", "2026-10-20", "A")]);
    let logs = [log("1", LONG_LIVE, &[("10-19T00", "公開終了")])];
    let map = companies();
    let moves = Case {
        index_at: "10-20T02",
        ..case(&records, &logs, &map)
    }
    .run();
    assert_eq!(ids(&moves.ended), [""; 0]);
}

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 20).unwrap()
}
fn sheet_row(cells: &[&str]) -> Vec<String> {
    cells.iter().map(|c| (*c).to_owned()).collect()
}
#[test]
fn only_a_day_with_fetched_listings_is_a_seen_day() {
    let good = sheet_row(&["2026-10-20 06:01", "合成社A", "123", "公開中"]);
    let login = sheet_row(&["2026-10-20 07:31", "合成社B", "", "ログインで止まっている"]);
    let refused = sheet_row(&["2026-10-20 07:31", "合成社C", "", "取得できない"]);
    let reason = sheet_row(&["2026-10-20 08:14", "", "", "取得できない"]);
    let source = sheet_row(&["取得日時", "2026-10-12 06:01"]);
    let read = |rows: &[&Vec<String>], source: Option<&Vec<String>>| {
        let rows: Vec<_> = rows.iter().map(|r| (*r).clone()).collect();
        let s = sheet_media("bruru", &rows, source, today()).source;
        (s.state, s.last_seen, s.stopped)
    };
    let day = |d: &str| Some(d.to_owned());
    assert_eq!(read(&[], None), ("stopped".into(), None, 0));
    // 全社で取れなかった日は、行に会社名と今日の時刻があっても見た日にしない。
    assert_eq!(read(&[&login, &refused], None), ("stopped".into(), None, 2));
    assert_eq!(
        read(&[&login, &good], None),
        ("not_tracked".into(), day("2026-10-20"), 1)
    );
    assert_eq!(
        read(&[&reason], Some(&source)),
        ("stopped".into(), day("2026-10-12"), 0)
    );
    // シートを読めないことは、取得が止まったこととは別。
    assert!(placeholder("unread")
        .iter()
        .all(|s| s.source.state == "unread"));
}

#[test]
fn an_end_written_by_the_medium_is_confirmed_and_replacements_are_told_apart() {
    let mut records = rows(&[
        ("1", HRH, "公開終了", "2026-10-19", "A"),
        ("2", HRH, "公開終了", "2026-10-19", "B"),
        ("3", HRH, "公開終了", "2026-10-19", "C"),
        // 1 の載せ替え。まだ案件に結び付いていない。
        ("11", HRH, "公開中", "2026-10-19", ""),
        // 2 の案件に、別の求人を公開した。
        ("12", HRH, "公開中", "2026-10-19", "B"),
    ]);
    records[3].title = records[0].title.clone();
    records[3].deal_ids.clear();
    for i in [1, 4] {
        records[i].title = Some(format!("合成の配送ドライバー{i}"));
        records[i].municipality = Some("合成市".into());
    }
    let ended: &[(&str, &str)] = &[("10-18T12", "公開終了")];
    let logs = [
        stated("1", ended),
        stated("2", ended),
        stated("3", ended),
        log("12", &[], &[("10-19T00", "公開中")]),
    ];
    let moves = case(&records, &logs, &companies()).run();
    let found: Vec<_> = moves
        .ended
        .iter()
        .map(|r| (r.id.as_str(), r.replaced, r.end_state.unwrap()))
        .collect();
    assert_eq!(
        found,
        [
            ("1", Some("same"), ListingEndState::Confirmed),
            ("2", Some("other"), ListingEndState::Confirmed),
            ("3", None, ListingEndState::Confirmed),
        ]
    );
    // 載せ替えただけの案件 A は 0 件に入れない。
    let zero = moves.zero_deals.unwrap();
    assert_eq!(
        zero.iter().map(|z| z.deal.id.as_str()).collect::<Vec<_>>(),
        ["C"]
    );

    // 一覧（索引）を作り直す前に終わった求人は、載せ替えかをまだ言えない。
    let moves = Case {
        index_at: "10-18T00",
        ..case(&records, &logs, &companies())
    }
    .run();
    assert_eq!(moves.ended[2].end_state, Some(ListingEndState::Pending));
}

#[test]
fn a_listing_prepared_as_private_is_new_when_it_first_goes_live() {
    let records = rows(&[("1", HRH, "公開中", "2026-10-19", "A")]);
    let logs = [log(
        "1",
        &[("10-12T00", "公開終了")],
        &[("10-15T00", "公開中")],
    )];
    let moves = case(&records, &logs, &companies()).run();
    assert_eq!(ids(&moves.published), ["1"]);
    assert!(moves.returned.is_empty());
}

#[test]
fn a_swap_needs_the_same_place_and_a_near_job() {
    assert_eq!(job_kind("段ボール製造工場の一般事務スタッフ"), Some("事務"));
    assert_eq!(
        job_kind("金属製品の営業サポート（未経験歓迎）"),
        Some("事務")
    );
    assert_eq!(job_kind("ルート営業（配送あり）"), Some("営業"));
    assert_eq!(job_kind("オープニングスタッフ"), None);

    let mut records = rows(&[
        ("1", HRH, "公開終了", "2026-10-19", "A"),
        ("2", HRH, "公開終了", "2026-10-19", "A"),
        ("3", HRH, "公開終了", "2026-10-19", "A"),
        ("4", HRH, "公開終了", "2026-10-19", "A"),
        ("5", HRH, "公開終了", "2026-10-19", "A"),
        ("11", HRH, "公開中", "2026-10-19", "A"),
        ("12", HRH, "公開中", "2026-10-19", "A"),
    ]);
    for (i, title, city) in [
        (0, "大型ドライバー", "合成市"),
        (1, "大型ドライバー", "別の市"),
        (2, "製造スタッフ", "合成市"),
        (3, "オープニングスタッフ", "合成市"),
        // 番号だけ変えて載せ替えた。載せ替え先は、製造スタッフの代わりには数えない。
        (4, "組立スタッフ", "合成市"),
        (5, "ルート配送ドライバー", "合成市"),
        (6, "組立スタッフ", "合成市"),
    ] {
        records[i].title = Some(title.into());
        records[i].municipality = Some(city.into());
    }
    let ended: &[(&str, &str)] = &[("10-18T12", "公開終了")];
    let mut logs = ["1", "2", "3", "4", "5"]
        .map(|id| stated(id, ended))
        .to_vec();
    logs.extend(["11", "12"].map(|id| log(id, &[], &[("10-19T00", "公開中")])));
    let moves = case(&records, &logs, &companies()).run();
    let found: Vec<_> = moves
        .ended
        .iter()
        .map(|r| (r.id.as_str(), r.replaced))
        .collect();
    assert_eq!(
        found,
        [
            ("1", Some("other")),
            ("2", None),
            ("3", None),
            ("4", None),
            ("5", Some("same"))
        ]
    );
}

#[test]
fn a_continued_contract_is_followed_by_the_next_one_of_the_same_company() {
    let deal = |id: &str, pipeline: &str, stage: &str| Deal {
        id: id.into(),
        pipeline: Some(pipeline.into()),
        stage: Some(stage.into()),
        ..Default::default()
    };
    let deals = [
        deal("1", "21596025", CONTINUED_STAGE),
        // 解約済（充足）は HubSpot では未完了だが、終わり。
        deal("2", "21596025", "90598807"),
        deal("9", "21596025", "164378752"),
        deal("10", "21596025", "164378752"),
        // 次の案件が解約済なら、継続済も終わり。
        deal("3", "21596025", CONTINUED_STAGE),
        deal("4", "21596025", "90598807"),
        // オプションは次の案件に選ばない。
        deal("11", "21596025", "1281526627"),
        // 解約済が前の案件だけなら、継続済はまだ契約中とみなす。
        deal("7", "21596025", "90598807"),
        deal("8", "21596025", CONTINUED_STAGE),
        // 1記事納品完了は途中、納品完了（全記事）は終わり。
        deal("5", "743961896", "1082007424"),
        deal("6", "743961896", "1082007429"),
    ];
    let mut map = home::CompanyMap::default();
    for (id, company) in [
        ("1", "x"),
        ("9", "x"),
        ("10", "x"),
        ("3", "y"),
        ("4", "y"),
        ("7", "z"),
        ("8", "z"),
        ("11", "y"),
    ] {
        map.deal_company.insert(id.into(), company.into());
    }
    // 二重に登録された同じ名前の会社（y の次の契約が y2 に付いている）。
    map.deal_company.insert("4".into(), "y2".into());
    for id in ["y", "y2"] {
        map.names.insert(id.into(), Some("合成 運輸".into()));
    }
    assert_eq!(
        successors(&deals, Some(&map)),
        BTreeMap::from([("1", Some("10")), ("3", None)])
    );
    assert!(successors(&deals, None).is_empty());
    let over: Vec<_> = deals
        .iter()
        .filter(|d| contract_over(d))
        .map(|d| d.id.as_str())
        .collect();
    assert_eq!(over, ["2", "4", "7", "6"]);

    // 前の契約にだけ結び付いた求人の終了は、次の契約の案件に出る。次も終わっていれば出さない。
    let mut records = rows(&[("1", HRH, "公開終了", "2026-10-19", "1")]);
    records.extend(rows(&[("2", HRH, "公開終了", "2026-10-19", "3")]));
    records.extend(rows(&[("3", HRH, "公開終了", "2026-10-19", "8")]));
    let logs = [
        stated("1", &[("10-18T12", "公開終了")]),
        stated("2", &[("10-18T12", "公開終了")]),
        stated("3", &[("10-18T12", "公開終了")]),
    ];
    let moves = compute(
        &Input {
            records: &records,
            deals: &deals,
            index_at: at("10-19T00"),
            logs: &logs,
            logs_at: at("10-20T00"),
            companies: Some(&map),
            sheets: &vec![],
            pages: &Pages::new("checking"),
            now: at("10-20T03"),
        },
        |_| true,
    );
    let found: Vec<_> = moves.ended.iter().map(|r| r.deals[0].id.as_str()).collect();
    assert_eq!(found, ["10", "8"]);
}

#[tokio::test]
async fn pages_that_vanish_all_at_once_are_not_counted() {
    use axum::{extract::Path, http::StatusCode, routing::get, routing::post, Json, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let site = base.clone();
    // 求人 ID 1〜9 はページなし、10 以降はあり、403 は断られる。
    let app = Router::new()
        .route(
            "/crm/v3/objects/0-420/batch/read",
            post(move |Json(body): Json<Value>| async move {
                let rows: Vec<Value> = body["inputs"].as_array().unwrap().iter().map(|x| {
                    let id = x["id"].as_str().unwrap();
                    json!({"id": id, "properties": {"url_reclogi": format!("{site}/job-data/{id}")}})
                }).collect();
                Json(json!({ "results": rows }))
            }),
        )
        .route(
            "/job-data/{id}",
            get(|Path(id): Path<u16>| async move {
                match id {
                    1..=9 => StatusCode::NOT_FOUND,
                    403 => StatusCode::FORBIDDEN,
                    _ => StatusCode::OK,
                }
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let service = JobReadService::for_test(base);
    let read = |ids: Vec<u16>, known: Option<Vec<u16>>| {
        let service = service.clone();
        async move {
            let text = |v: Vec<u16>| v.into_iter().map(|i| i.to_string());
            let rows: Vec<_> = text(ids).map(|i| (i.clone(), i)).collect();
            let known = known.map(|v| text(v).collect());
            read_pages(&service, &rows, known.as_ref(), Duration::ZERO)
                .await
                .map(|gone| gone.len())
        }
    };
    assert_eq!(read((8..20).collect(), Some(vec![])).await, Ok(2));
    assert!(read((1..20).collect(), Some(vec![])).await.is_err());
    // 起動の直後は前の回が無いので、無いページが 3 分の 1 を超えていても受け入れる。
    // 確かめられなかった回は、前の回に数えない（次の回も起動の直後と同じ）。
    assert_eq!(read((1..20).collect(), None).await, Ok(9));
    assert_eq!(Pages::new("unread").known(), None);
    // 1 件もページが無いときは、起動の直後でも受け入れない。
    assert!(read((1..10).collect(), None).await.is_err());
    // 前から無いと分かっているページは、急に無くなったことにしない。
    assert_eq!(read((1..20).collect(), Some((1..9).collect())).await, Ok(9));
    assert!(read(vec![10, 403], None).await.is_err());
}

#[test]
fn a_reclogi_listing_without_a_page_is_not_live() {
    let records = rows(&[
        ("1", "id_reclogi", "公開中", "", "A"),
        ("2", "id_reclogi", "公開中", "", "A"),
    ]);
    let moves = Case {
        pages: Pages {
            day: Some(today()),
            gone: BTreeSet::from(["m2".to_owned()]),
            ..Pages::new("ok")
        },
        ..case(&records, &[], &companies())
    }
    .run();
    let source = moves.sources.iter().find(|s| s.media == "reclogi").unwrap();
    assert_eq!(
        (source.state.as_str(), source.live, source.pages_gone),
        ("ok", Some(1), 1)
    );
    assert_eq!(source.last_seen.as_deref(), Some("2026-10-20"));
}
