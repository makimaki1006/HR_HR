//! 応募の報告。直近に応募があり、顧客への報告がまだかもしれない案件の一覧（読み取りだけ。メールは送らない）。
//!
//! 送ったかどうかの正本は、メールを送る GAS の中の記録だけで、HR_HR からは読めない（2026-12-22 時点）。
//! 代わりの手がかりは、夜に更新するシート「CS_メール履歴」の「応募の報告」（HubSpot に残ったメール）で、
//! 残らないメールもあるので、**記録が無いことを「送っていない」、有ることを「送信済み」とは言わない**。
//! 応募・取引・シートは案件管理の既存のキャッシュから作り、HubSpot・Google の呼び出しは増やさない。
use super::owner_todo::{self, OwnerQuery, Snapshot, ENDED_STAGES};
use super::*;
use crate::crm::applicants::{ranked_deal, report_deal};
use crate::handlers::call_quality::sheets::SheetData;
use crate::handlers::cs_dashboard as cs;
use crate::hubspot::HubSpotRecord;
use chrono::NaiveDate;

/// 「新しい応募」とみなす日数（今日を含む）。仮の値（2026-12-22 Claude の案、未合意）。
const RECENT_DAYS: i64 = 7;
/// 「CS_メール履歴」で応募の報告に付く種類。面接の日程など、応募者についてのほかの連絡も入る。
const REPORT_KIND: &str = "応募の報告";
/// メールの記録を集めているパイプライン（リクロジ_納品管理）。
const MAIL_PIPELINE: &str = "21596025";

#[derive(Serialize, ts_rs::TS)]
struct ApplicantReportRow {
    deal_id: String,
    deal_name: Option<String>,
    company: Option<String>,
    consultant: Option<String>,
    /// 直近 `days` 日の応募数（同じ求人への同じ人の 2 件目以降は数えない）。
    #[ts(type = "number")]
    applications: usize,
    latest_application: String,
    /// 応募の日と、メールの記録の時点（`mail_until`）を比べた結果。`report_state` を参照。
    #[ts(type = "'after' | 'same_day' | 'unknown' | 'not_yet' | 'unavailable'")]
    report: &'static str,
    /// メールの記録で確かめられる最後の応募の日（`mail_until` より前）。無ければ null。
    checked_application: Option<String>,
    /// 見つかった最後の記録（最後の応募より前のものも含む）。
    last_mail: Option<ApplicantReportMail>,
    /// 応募者管理シート。出せないときは null（理由は `sheet_problem`）。
    sheet_url: Option<String>,
    /// missing = 取引に URL が無い / not_web = URL の形でない
    /// / other_company = 同じ会社と確かめられない取引のシートしか無い
    #[ts(type = "'missing' | 'not_web' | 'other_company' | null")]
    sheet_problem: Option<&'static str>,
    /// 前の契約の取引に入っていたシートのとき true。
    sheet_from_other_deal: bool,
    /// 報告メールの確認画面（開くだけでは送らない）。設定が無い・Google のシートでないときは null。
    confirm_url: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
struct ApplicantReportMail {
    date: String,
    subject: String,
}
#[derive(Serialize, ts_rs::TS)]
struct ApplicantReportList {
    #[ts(type = "'ready' | 'preparing' | 'failed'")]
    status: &'static str,
    #[ts(type = "number")]
    days: i64,
    rows: Vec<ApplicantReportRow>,
    /// 応募を集計した時刻。
    facts_built_at: Option<String>,
    /// メールの記録がある最後の日。この日の途中までしか無いことがある。読めていなければ null。
    mail_until: Option<String>,
    /// 終わった契約だけに付いていて、一覧に出していない直近の応募の数。
    #[ts(type = "number")]
    ended_applications: usize,
    refresh_failed: bool,
    /// 確認画面の URL が設定されているか。
    confirm_ready: bool,
}

/// Google スプレッドシートの ID。ほかの URL は None。
fn spreadsheet_id(url: &str) -> Option<&str> {
    let rest = url
        .trim()
        .strip_prefix("https://docs.google.com/")?
        .split_once("spreadsheets/")?
        .1;
    let id = rest
        .strip_prefix("d/")
        .or_else(|| rest.strip_prefix("u/")?.split_once("/d/").map(|(_, r)| r))?
        .split(['/', '?', '#'])
        .next()?;
    (id.len() >= 20
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(id)
}
/// 画面のリンクに出してよい URL だけを通す。
fn web_url(url: &str) -> Option<String> {
    let url = url.trim();
    (url.starts_with("https://") && !url.contains(|c: char| c.is_whitespace() || c.is_control()))
        .then(|| url.to_owned())
}
/// 環境変数 `APPLICANT_MAIL_APP_URL` の値。GAS の正式な /exec の URL だけを受け付ける。
fn confirm_app(env: Option<&str>) -> Option<String> {
    let url = env?.trim();
    (url.starts_with("https://script.google.com/")
        && url.ends_with("/exec")
        && !url.contains(|c: char| c.is_whitespace() || matches!(c, '?' | '#')))
    .then(|| url.to_owned())
}
fn hs_record(record: &Record) -> HubSpotRecord {
    HubSpotRecord {
        id: record.id.clone(),
        properties: record.properties.clone(),
        created_at: None,
        updated_at: None,
        archived: false,
    }
}
/// 取引ごとの「応募の報告」の最後のメール（日付と件名）。
fn report_mails(mail: &SheetData) -> BTreeMap<&str, (NaiveDate, &str, &str)> {
    let mut by: BTreeMap<&str, (NaiveDate, &str, &str)> = BTreeMap::new();
    for row in &mail.rows {
        if mail.get(row, "種類").trim() != REPORT_KIND || mail.get(row, "向き").trim() != "送った"
        {
            continue;
        }
        let (deal, at) = (
            mail.get(row, "deal_id").trim(),
            mail.get(row, "送信日時（JST）").trim(),
        );
        let Some(day) = cs::date10(at).filter(|_| !deal.is_empty()) else {
            continue;
        };
        if by.get(deal).is_none_or(|(_, last, _)| at > *last) {
            by.insert(deal, (day, at, mail.get(row, "件名").trim()));
        }
    }
    by
}

/// メールの記録がどの日まであるか。`CS_メタ` の時刻はシート全体の取得時刻で、メールだけ更新が止まると
/// 新しく見えるので、記録の中の最も新しい送信日とも比べて早い方を使う。
fn mail_until(mail: &SheetData, meta: Option<&SheetData>) -> Option<NaiveDate> {
    let newest = mail
        .rows
        .iter()
        .filter_map(|r| cs::date10(mail.get(r, "送信日時（JST）").trim()))
        .max()?;
    let taken = meta
        .and_then(cs::data_as_of)
        .and_then(|at| cs::date10(at.trim()));
    Some(taken.map_or(newest, |t| t.min(newest)))
}
/// 応募の日と最後の報告メールの日を比べる。応募は日付だけなので、同じ日の前後は決められない。
/// - unknown: 確かめられる応募（記録の時点より前の日）のあとに、記録が無い
/// - same_day: 応募と同じ日に記録がある
/// - not_yet: 残りの応募が記録の時点以降で、まだ確かめられない
/// - after: 最後の応募の翌日以降に記録がある
fn report_state(
    checked: Option<NaiveDate>,
    latest: NaiveDate,
    mail: Option<NaiveDate>,
) -> &'static str {
    match (checked, mail) {
        (_, Some(m)) if m > latest => "after",
        (Some(c), m) if m.is_none_or(|m| m < c) => "unknown",
        (c, Some(m)) if m == latest || c == Some(m) => "same_day",
        _ => "not_yet",
    }
}

fn build(
    snapshot: &Snapshot,
    query: &OwnerQuery,
    email: &str,
    today: NaiveDate,
    mail: Option<(&SheetData, NaiveDate)>,
    app: Option<&str>,
) -> (Vec<ApplicantReportRow>, usize) {
    let (owner, _) = snapshot.selection(query, email);
    // 応募 → 付いている取引。更新した契約などで 1 件の応募が複数の取引に付く。
    let mut applications: BTreeMap<&str, (NaiveDate, Vec<String>)> = BTreeMap::new();
    for (deal, facts) in &snapshot.facts {
        for (id, day) in &facts.application_days {
            let Some(day) = day.filter(|d| (0..RECENT_DAYS).contains(&(today - *d).num_days()))
            else {
                continue;
            };
            applications
                .entry(id)
                .or_insert_with(|| (day, vec![]))
                .1
                .push(deal.clone());
        }
    }
    // 会社の ID が両方あって同じときだけ、同じ会社とみなす。
    let same_company = |a: &str, b: &str| {
        a == b
            || snapshot
                .companies
                .get(a)
                .zip(snapshot.companies.get(b))
                .is_some_and(|(a, b)| !a.0.is_empty() && a.0 == b.0)
    };
    // 1 件の応募は、集計対象の取引のうち 1 つだけに数える（生きている主契約 → 新しい契約の順）。
    // 同じ組み合わせの取引は同じ答えになるので、組み合わせごとに 1 回だけ選ぶ。
    let mut by_deals: BTreeMap<Vec<String>, Vec<NaiveDate>> = BTreeMap::new();
    for (day, deals) in applications.into_values() {
        by_deals.entry(deals).or_default().push(day);
    }
    #[derive(Default)]
    struct Group {
        days: Vec<NaiveDate>,
        sheet: Option<(String, String)>,
        other_company: bool,
    }
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for (ids, days) in by_deals {
        let records: Vec<_> = ids
            .iter()
            .filter_map(|id| snapshot.deals.get(id))
            .map(|d| hs_record(&d.record))
            .collect();
        let Some(current) = ranked_deal(&ids, &records) else {
            continue;
        };
        // 別の会社の取引に付いたシートは使わない（求人票が 2 社の取引に付いていることがある）。
        let mine: Vec<_> = ids
            .iter()
            .filter(|id| same_company(&current.id, id))
            .cloned()
            .collect();
        let sheet = report_deal(&mine, &records).and_then(|r| {
            let url = r.properties.get("customer_sheet_url")?.as_deref()?;
            Some((r.id.clone(), url.trim().to_owned()))
        });
        let g = groups.entry(current.id.clone()).or_default();
        g.days.extend(days);
        g.other_company |= sheet.is_none() && report_deal(&ids, &records).is_some();
        // この取引自身のシートを優先する。
        if g.sheet.is_none() || sheet.as_ref().is_some_and(|(id, _)| *id == current.id) {
            g.sheet = sheet.or(g.sheet.take());
        }
    }
    let mails = mail.map(|(m, _)| report_mails(m));
    let mut ended = 0;
    // 同じシートを使う取引（前の契約・同じ拠点の別の取引）に付いた記録も見る。
    let mut same_sheet: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, d) in &snapshot.deals {
        if let Some(sheet) = d
            .record
            .value("customer_sheet_url")
            .and_then(spreadsheet_id)
        {
            same_sheet.entry(sheet).or_default().push(id);
        }
    }
    let mut rows: Vec<_> = groups
        .into_iter()
        .filter_map(|(id, g)| {
            let deal = snapshot.deals.get(&id)?;
            if !snapshot.matches(&id, query.field(), owner.as_deref()) {
                return None;
            }
            if ENDED_STAGES.contains(&deal.record.value("dealstage").unwrap_or("")) {
                ended += g.days.len();
                return None;
            }
            let latest = *g.days.iter().max()?;
            let sheet_id = g.sheet.as_ref().and_then(|(_, url)| spreadsheet_id(url));
            let last = mails.as_ref().and_then(|m| {
                sheet_id
                    .and_then(|s| same_sheet.get(s))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|d| same_company(&id, d))
                    .chain([id.as_str()])
                    .filter_map(|d| m.get(d))
                    .max_by_key(|(_, at, _)| *at)
            });
            let until = mail
                .map(|(_, until)| until)
                .filter(|_| deal.record.value("pipeline") == Some(MAIL_PIPELINE));
            let checked = until.and_then(|u| g.days.iter().copied().filter(|d| *d < u).max());
            let report = until.map_or("unavailable", |_| {
                report_state(checked, latest, last.map(|(day, ..)| *day))
            });
            let sheet_url = g.sheet.as_ref().and_then(|(_, url)| web_url(url));
            Some(ApplicantReportRow {
                deal_name: deal.record.value("dealname").map(str::to_owned),
                company: snapshot.companies.get(&id).and_then(|c| c.1.clone()),
                consultant: snapshot
                    .owners
                    .iter()
                    .find(|o| Some(o.id.as_str()) == deal.assignment.consultant.as_deref())
                    .map(|o| o.name.clone()),
                applications: g.days.len(),
                latest_application: latest.to_string(),
                report,
                checked_application: checked.map(|d| d.to_string()),
                last_mail: last.map(|(day, _, subject)| ApplicantReportMail {
                    date: day.to_string(),
                    subject: (*subject).to_owned(),
                }),
                sheet_from_other_deal: g.sheet.as_ref().is_some_and(|(d, _)| *d != id),
                confirm_url: app
                    .zip(sheet_id)
                    .map(|(app, sheet)| format!("{app}?sheet={sheet}")),
                sheet_problem: match (&sheet_url, &g.sheet) {
                    (Some(_), _) => None,
                    (None, Some(_)) => Some("not_web"),
                    (None, None) if g.other_company => Some("other_company"),
                    (None, None) => Some("missing"),
                },
                sheet_url,
                deal_id: id,
            })
        })
        .collect();
    // 担当が確かめるものを先に、その中は新しい応募から。
    let order = |r: &ApplicantReportRow| match r.report {
        "unknown" => 0,
        "same_day" => 1,
        "not_yet" | "unavailable" => 2,
        _ => 3,
    };
    rows.sort_by(|a, b| {
        order(a)
            .cmp(&order(b))
            .then_with(|| b.latest_application.cmp(&a.latest_application))
            .then_with(|| a.deal_id.cmp(&b.deal_id))
    });
    (rows, ended)
}

pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    crate::auth::consulting_testers::require(&session, &state).await?;
    query.validate()?;
    let view = owner_todo::work_view(listings::service(&access)?).await;
    let app = confirm_app(std::env::var("APPLICANT_MAIL_APP_URL").ok().as_deref());
    let mut body = ApplicantReportList {
        status: if view.failed { "failed" } else { "preparing" },
        days: RECENT_DAYS,
        rows: vec![],
        facts_built_at: view.facts_built_at.map(|t| t.to_rfc3339()),
        mail_until: None,
        ended_applications: 0,
        refresh_failed: view.failed,
        confirm_ready: app.is_some(),
    };
    // 応募の集計が無い間は 0 件と見せない。
    if let Some(snapshot) = view.snapshot.filter(|s| s.complete && !view.partial) {
        // 手元のシートだけを見る（画面を待たせない。古ければ裏で取り直しが始まる）。
        let (mut mail, mut meta) = (None, None);
        if let Ok(cq) = crate::handlers::call_quality::routes::cq_state() {
            cs::note_view(None).await;
            mail = cq.store.latest(cs::SHEET_MAIL_HISTORY).await;
            meta = cq.store.latest(cs::SHEET_META).await;
        }
        // 見出しだけ・空のシートは「記録が無い」ではなく「見られない」。
        let mail = mail
            .as_deref()
            .and_then(|m| Some((m, mail_until(m, meta.as_deref())?)));
        body.status = "ready";
        body.mail_until = mail.map(|(_, until)| until.to_string());
        (body.rows, body.ended_applications) = build(
            &snapshot,
            &query,
            &email,
            owner_todo::today(chrono::Utc::now()),
            mail,
            app.as_deref(),
        );
    }
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}

#[cfg(test)]
mod tests {
    use super::super::owner_todo::{Assignment, WorkDeal};
    use super::super::todo_signals::Facts;
    use super::*;

    const LIVE: &str = "52016153";
    const SHEET: &str =
        "https://docs.google.com/spreadsheets/d/fictionalSheet_000000000001/edit#gid=0";
    fn day(s: &str) -> NaiveDate {
        owner_todo::date(s).unwrap()
    }
    fn add(
        s: &mut Snapshot,
        id: &str,
        stage: &str,
        start: &str,
        sheet: &str,
        apps: &[(&str, &str)],
    ) {
        let record = Record {
            id: id.into(),
            properties: [
                ("dealname", format!("架空の案件{id}")),
                ("pipeline", MAIL_PIPELINE.to_owned()),
                ("dealstage", stage.to_owned()),
                ("contract_start_date", start.to_owned()),
                ("customer_sheet_url", sheet.to_owned()),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), Some(v)))
            .collect(),
        };
        s.deals.insert(
            id.into(),
            WorkDeal {
                assignment: Assignment::from_record(&record),
                record,
            },
        );
        s.facts.insert(
            id.into(),
            Facts {
                application_days: apps
                    .iter()
                    .map(|(a, d)| ((*a).into(), owner_todo::date(d)))
                    .collect(),
                ..Facts::default()
            },
        );
    }
    fn mail(rows: &[[&str; 5]]) -> SheetData {
        SheetData {
            header: ["deal_id", "送信日時（JST）", "向き", "件名", "種類"]
                .map(str::to_owned)
                .to_vec(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|s| Arc::from(*s)).collect())
                .collect(),
            fetched_at: std::time::Instant::now(),
        }
    }
    /// メールの記録は 12/21 まである、とする。
    fn run(s: &Snapshot, m: Option<&SheetData>, app: Option<&str>) -> Vec<ApplicantReportRow> {
        run_all(s, m, app).0
    }
    fn run_all(
        s: &Snapshot,
        m: Option<&SheetData>,
        app: Option<&str>,
    ) -> (Vec<ApplicantReportRow>, usize) {
        let all = OwnerQuery {
            owner_field: None,
            owner: Some("all".into()),
        };
        let m = m.map(|m| (m, day("2026-12-21")));
        build(s, &all, "a@example.test", day("2026-12-22"), m, app)
    }

    #[test]
    fn a_missing_mail_record_is_unknown_and_never_reported() {
        let mut s = Snapshot::default();
        // 7 日の窓: 16 日は入り、15 日は入らない
        add(
            &mut s,
            "1",
            LIVE,
            "2026-10-01",
            SHEET,
            &[("a", "2026-12-16"), ("b", "2026-12-15")],
        );
        add(&mut s, "2", LIVE, "2026-10-01", "", &[("c", "2026-12-20")]);
        add(&mut s, "3", LIVE, "2026-10-01", "", &[("d", "2026-12-20")]);
        add(&mut s, "4", LIVE, "2026-10-01", "", &[("e", "2026-12-15")]);
        let m = mail(&[
            // 応募より前の記録だけ・種類が違う・受けたメールは、報告の手がかりにしない
            ["1", "2026-12-10 09:00", "送った", "前の報告", "応募の報告"],
            ["1", "2026-12-21 09:00", "送った", "日程", "MTG予定"],
            ["1", "2026-12-21 09:00", "受けた", "返信", "応募の報告"],
            ["2", "2026-12-20 09:00", "送った", "同じ日", "応募の報告"],
            ["3", "2026-12-21 09:00", "送った", "翌日", "応募の報告"],
        ]);
        let rows = run(&s, Some(&m), None);
        let got: Vec<_> = rows
            .iter()
            .map(|r| (r.deal_id.as_str(), r.applications, r.report))
            .collect();
        assert_eq!(
            got,
            [("1", 1, "unknown"), ("2", 1, "same_day"), ("3", 1, "after")]
        );
        assert_eq!(rows[0].last_mail.as_ref().unwrap().date, "2026-12-10");
        // シートを読めていないときは、記録が無いのではなく見られない
        assert!(run(&s, None, None)
            .iter()
            .all(|r| r.report == "unavailable"));
    }

    #[test]
    fn an_application_on_two_contracts_belongs_to_the_live_one_and_uses_the_known_sheet() {
        let mut s = Snapshot::default();
        add(
            &mut s,
            "1",
            ENDED_STAGES[0],
            "2026-01-01",
            SHEET,
            &[("a", "2026-12-20"), ("b", "2026-12-21")],
        );
        add(
            &mut s,
            "2",
            LIVE,
            "2026-07-01",
            "",
            &[("a", "2026-12-20"), ("b", "2026-12-21")],
        );
        // 終わった契約だけに付く応募は出さない
        add(
            &mut s,
            "3",
            ENDED_STAGES[0],
            "2026-01-01",
            SHEET,
            &[("c", "2026-12-21")],
        );
        for id in ["1", "2", "3"] {
            s.companies.insert(id.into(), ("c1".into(), None));
        }
        // 前の契約に付いたメールも、同じシートの記録として見る
        let m = mail(&[["1", "2026-12-22 08:00", "送った", "報告", "応募の報告"]]);
        let (rows, ended) = run_all(
            &s,
            Some(&m),
            Some("https://script.google.com/macros/s/fictional/exec"),
        );
        assert_eq!((rows.len(), ended), (1, 1));
        let r = &rows[0];
        assert_eq!(
            (r.deal_id.as_str(), r.applications, r.report),
            ("2", 2, "after")
        );
        assert!(r.sheet_from_other_deal);
        assert_eq!(r.sheet_url.as_deref(), Some(SHEET));
        assert_eq!(
            r.confirm_url.as_deref(),
            Some("https://script.google.com/macros/s/fictional/exec?sheet=fictionalSheet_000000000001")
        );
    }

    #[test]
    fn applications_after_the_mail_record_are_not_counted_as_missing() {
        let mut s = Snapshot::default();
        let apps: [(&str, &[(&str, &str)]); 5] = [
            ("1", &[("a", "2026-12-22")]),
            // 記録の時点と同じ日は、その日の途中までしか無い
            ("2", &[("b", "2026-12-21")]),
            // 新しい応募が来ても、確かめられる前の応募の「見つからない」は隠さない
            ("3", &[("c", "2026-12-18"), ("d", "2026-12-22")]),
            ("4", &[("e", "2026-12-18"), ("f", "2026-12-22")]),
            ("5", &[("g", "2026-12-18"), ("h", "2026-12-22")]),
        ];
        for (id, apps) in apps {
            add(&mut s, id, LIVE, "2026-10-01", "", apps);
        }
        let m = mail(&[
            ["4", "2026-12-18 09:00", "送った", "同じ日", "応募の報告"],
            ["5", "2026-12-19 09:00", "送った", "翌日", "応募の報告"],
        ]);
        let got: BTreeMap<_, _> = run(&s, Some(&m), None)
            .into_iter()
            .map(|r| (r.deal_id, (r.report, r.checked_application)))
            .collect();
        let checked = Some("2026-12-18".to_owned());
        assert_eq!(got["1"], ("not_yet", None));
        assert_eq!(got["2"], ("not_yet", None));
        assert_eq!(got["3"], ("unknown", checked.clone()));
        assert_eq!(got["4"], ("same_day", checked.clone()));
        assert_eq!(got["5"], ("not_yet", checked));
    }

    #[test]
    fn the_mail_record_ends_at_the_older_of_the_fetch_and_the_newest_mail() {
        let meta = |at: &str| SheetData {
            header: ["key", "value"].map(str::to_owned).to_vec(),
            rows: vec![[Arc::from("データ取得時刻(JST)"), Arc::from(at)]
                .into_iter()
                .collect()],
            fetched_at: std::time::Instant::now(),
        };
        let m = mail(&[["1", "2026-12-18 09:00", "送った", "日程", "MTG予定"]]);
        let until = |at| mail_until(&m, Some(&meta(at)));
        assert_eq!(until("2026-12-21 21:30"), Some(day("2026-12-18")));
        assert_eq!(until("2026-12-17 21:30"), Some(day("2026-12-17")));
        assert_eq!(mail_until(&mail(&[]), None), None);
    }

    #[test]
    fn a_sheet_of_another_company_is_never_linked() {
        let app = Some("https://script.google.com/macros/s/fictional/exec");
        let mut s = Snapshot::default();
        let apps = [("a", "2026-12-20")];
        add(&mut s, "1", LIVE, "2026-01-01", SHEET, &apps);
        add(&mut s, "2", LIVE, "2026-07-01", "", &apps);
        let m = mail(&[["1", "2026-12-21 09:00", "送った", "報告", "応募の報告"]]);
        // 会社が違うとき・分からないときは、シートも確認画面も出さない
        for other in [Some("c1"), None] {
            s.companies.clear();
            s.companies.insert("2".into(), ("c2".into(), None));
            if let Some(c) = other {
                s.companies.insert("1".into(), (c.into(), None));
            }
            let r = &run(&s, Some(&m), app)[0];
            assert_eq!(r.deal_id, "2");
            assert_eq!((&r.sheet_url, &r.confirm_url), (&None, &None));
            assert_eq!(r.sheet_problem, Some("other_company"));
            assert_eq!(r.report, "unknown");
        }
        s.companies.insert("1".into(), ("c2".into(), None));
        let r = &run(&s, Some(&m), app)[0];
        assert_eq!(r.sheet_url.as_deref(), Some(SHEET));
        assert_eq!((r.sheet_problem, r.report), (None, "after"));
    }

    #[test]
    fn links_are_limited_to_known_addresses() {
        let id = "fictionalSheet_000000000001";
        for url in [
            format!("https://docs.google.com/spreadsheets/d/{id}"),
            format!("https://docs.google.com/spreadsheets/u/1/d/{id}/edit"),
            format!("https://docs.google.com/a/example.test/spreadsheets/d/{id}?x=1"),
        ] {
            assert_eq!(spreadsheet_id(&url), Some(id), "{url}");
        }
        for url in [
            "https://example.test/spreadsheets/d/fictionalSheet_000000000001",
            "https://docs.google.com/spreadsheets/d/short",
            "javascript:alert(1)",
        ] {
            assert_eq!(spreadsheet_id(url), None, "{url}");
        }
        assert_eq!(web_url("javascript:alert(1)"), None);
        let ok = "https://script.google.com/a/example.test/macros/s/fictional/exec";
        assert_eq!(confirm_app(Some(ok)).as_deref(), Some(ok));
        for bad in [
            "",
            "https://example.test/exec",
            "https://script.google.com/macros/s/fictional/dev",
            "https://script.google.com/macros/s/fictional/exec?admin=1",
        ] {
            assert_eq!(confirm_app(Some(bad)), None, "{bad}");
        }
        assert_eq!(confirm_app(None), None);
    }

    #[test]
    fn export_applicant_report_types() {
        use ts_rs::TS;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/src/generated");
        ApplicantReportList::export_all(&ts_rs::Config::default().with_out_dir(dir)).unwrap();
    }
}
