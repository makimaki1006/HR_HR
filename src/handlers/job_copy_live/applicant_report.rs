//! 応募の報告。直近に応募があり、顧客への報告がまだかもしれない案件の一覧（読み取りだけ。メールは送らない）。
//!
//! 手がかりは HubSpot に残った送信メール（`report_mails`）。応募 1 件ごとに、応募のあとの知らせか、
//! その人の名前が入った連絡があるかを見る。HubSpot に残らない連絡（電話・チャット・残らない送り方のメール）も
//! あるので、**記録が無いことを「送っていない」とは言わない**。
use super::owner_todo::{self, OwnerQuery, Snapshot, ENDED_STAGES};
use super::report_mails::{last_report, Mail, Status, Store};
use super::report_match::{evidence, Applicant, Evidence};
use super::*;
use crate::crm::applicants::{ranked_deal, report_deal};
use crate::hubspot::HubSpotRecord;
use chrono::NaiveDate;

/// 「新しい応募」とみなす日数（今日を含む）。仮の値（2026-12-22 Claude の案、未合意）。
const RECENT_DAYS: i64 = 7;
/// 流れの見張り役が見る応募の、一番古い日まで（今日を含まない）。5 営業日は、連休をはさむと 13 日になる。
/// 応募の時刻・氏名と、メールの本文はこの日数だけ読む（画面と見張り役が同じ控えを使うため、広い方にそろえる）。
const WATCH_DAYS: i64 = 14;
/// 応募の集計がこれより古ければ、いつの分かを添える（仮）。
const FACTS_OLD: chrono::Duration = chrono::Duration::hours(3);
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
    /// 報告の記録が無い応募の数。報告が要るかを担当が決める応募（`screened`）は入れない。
    #[ts(type = "number")]
    unreported: usize,
    /// 記録が無い応募。画面には返さない（流れの見張り役が使う）。
    #[serde(skip)]
    #[ts(skip)]
    missing: Vec<MissingApp>,
    /// 記録が無い応募のうち、最も古い応募の日。
    unreported_since: Option<String>,
    /// その応募の日から今日までの日数。
    #[ts(type = "number | null")]
    unreported_days: Option<i64>,
    /// 記録が無く、ペルソナ外・対象外・連絡不能のステージにある応募の数。
    #[ts(type = "number")]
    screened: usize,
    /// メールの記録は無いが、選考が進んでいるので伝わっているとみなした応募の数。
    #[ts(type = "number")]
    by_stage: usize,
    /// 知らせのメールはあるが、この応募のことか決めきれない応募の数（同じ日で前後が分からないものを含む）。
    #[ts(type = "number")]
    uncertain: usize,
    /// 記録ありとした根拠のメール（新しい順）。
    basis_mails: Vec<ApplicantReportMail>,
    /// `uncertain` のもとになったメール（新しい順）。
    uncertain_mails: Vec<ApplicantReportMail>,
    /// いまのメールで確かめられていない応募の数（読み直しに失敗している間の「記録が無い」応募と、
    /// 最後に読めたあとに入った応募）。
    #[ts(type = "number")]
    unread: usize,
    /// unreported = 記録が無い応募がある / no_log = 担当のメールが HubSpot に 1 通も無く、確かめられない
    /// / unread = 記録が見当たらないが、いまのメールまで読めていない
    /// / check = 残りは、決めきれない応募か、報告が要るかを担当が決める応募だけ
    /// / done = 全部に記録がある / unavailable = メールを読めていない
    #[ts(type = "'unreported' | 'no_log' | 'unread' | 'check' | 'done' | 'unavailable'")]
    report: &'static str,
    /// 応募の知らせか、記録ありの根拠にした連絡のうち最後のもの（`mail_from` 以降。最後の応募より前のものも含む）。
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
    /// 送った時刻（日本時間）。
    at: String,
    /// 送った日から今日までの日数。
    #[ts(type = "number")]
    days_ago: i64,
    /// HubSpot の件名のまま（応募者の名前が書かれていることがある）。
    subject: String,
    /// HubSpot のメールの画面。
    url: String,
    /// このメールに名前がある、直近の応募者。
    names: Vec<String>,
    /// 件名だけでは応募の知らせと分からないときの、本文の一文。
    said: Option<String>,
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
    /// stale = 読み直しに失敗していて、前に読めた分だけで出している / updating = しばらく開かれて
    /// いなかったので、空いた分を読んでいる。どちらも `mail_read_at` より後のメールは見ていない。
    #[ts(type = "'ready' | 'stale' | 'updating' | 'loading' | 'failed'")]
    mail_status: &'static str,
    /// メールを最後に読んだ時刻と、読んだ範囲の最初の日。
    mail_read_at: Option<String>,
    mail_from: Option<String>,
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
/// 直近の応募 → 応募の日と、付いている取引。更新した契約などで 1 件の応募が複数の取引に付く。
fn recent(
    snapshot: &Snapshot,
    from: NaiveDate,
    today: NaiveDate,
) -> BTreeMap<&str, (NaiveDate, Vec<String>)> {
    let mut applications: BTreeMap<&str, (NaiveDate, Vec<String>)> = BTreeMap::new();
    for (deal, facts) in &snapshot.facts {
        for (id, day) in &facts.application_days {
            if let Some(day) = day.filter(|d| (from..=today).contains(d)) {
                let entry = applications.entry(id).or_insert_with(|| (day, vec![]));
                entry.1.push(deal.clone());
            }
        }
    }
    applications
}

/// 画面に出す応募の、一番古い日
fn screen_from(today: NaiveDate) -> NaiveDate {
    today - chrono::Duration::days(RECENT_DAYS - 1)
}
/// 時刻・氏名を読む応募（画面と見張り役で同じ）
fn applicants_to_read(snapshot: &Snapshot, today: NaiveDate) -> Vec<String> {
    recent(snapshot, today - chrono::Duration::days(WATCH_DAYS), today)
        .into_keys()
        .map(str::to_owned)
        .collect()
}

/// `from` 以降の応募を、案件ごとにまとめる。
#[allow(clippy::too_many_arguments)]
fn build(
    snapshot: &Snapshot,
    query: &OwnerQuery,
    email: &str,
    from: NaiveDate,
    today: NaiveDate,
    mail: Option<(&Store, bool)>,
    app: Option<&str>,
) -> (Vec<ApplicantReportRow>, usize) {
    let (owner, _) = snapshot.selection(query, email);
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
    let mut by_deals: BTreeMap<Vec<String>, Vec<(NaiveDate, String)>> = BTreeMap::new();
    for (id, (day, deals)) in recent(snapshot, from, today) {
        by_deals
            .entry(deals)
            .or_default()
            .push((day, id.to_owned()));
    }
    #[derive(Default)]
    struct Group {
        apps: Vec<(NaiveDate, String)>,
        sheet: Option<(String, String)>,
        other_company: bool,
    }
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for (ids, apps) in by_deals {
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
        g.apps.extend(apps);
        g.other_company |= sheet.is_none() && report_deal(&ids, &records).is_some();
        // この取引自身のシートを優先する。
        if g.sheet.is_none() || sheet.as_ref().is_some_and(|(id, _)| *id == current.id) {
            g.sheet = sheet.or(g.sheet.take());
        }
    }
    let index = mail.map(|(m, _)| m.index(|d| snapshot.deals.contains_key(d)));
    let portal = crate::hubspot::deep_link::hubspot_portal_id();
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
                ended += g.apps.len();
                return None;
            }
            let latest = g.apps.iter().map(|(day, _)| *day).max()?;
            let sheet_id = g.sheet.as_ref().and_then(|(_, url)| spreadsheet_id(url));
            let found: Vec<&Mail> = index.as_ref().map_or_else(Vec::new, |index| {
                let deals: Vec<&str> = sheet_id
                    .and_then(|s| same_sheet.get(s))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|d| *d != id && same_company(&id, d))
                    .chain([id.as_str()])
                    .collect();
                index.mails(&deals, sheet_id, |d| same_company(&id, d))
            });
            // 応募ごとの手がかり。時刻・氏名をまだ読めていない応募は、突き合わせずに None。
            let people: Vec<Option<&Applicant>> = g
                .apps
                .iter()
                .map(|(_, app)| mail.and_then(|(m, _)| m.applicant(app)))
                .collect();
            let known: Vec<(NaiveDate, &Applicant)> = g
                .apps
                .iter()
                .zip(&people)
                .filter_map(|((day, _), who)| Some((*day, (*who)?)))
                .collect();
            let contents: Vec<_> = found.iter().map(|m| (m.at, &m.content)).collect();
            let results = evidence(&known, &contents);
            let count = |e: Evidence| results.iter().filter(|x| **x == e).count();
            // 古いメールしか無い間は、記録が無いと言い切らない。
            let current = mail.is_some_and(|(_, current)| current);
            let missing: Vec<MissingApp> = results
                .iter()
                .zip(
                    g.apps
                        .iter()
                        .zip(&people)
                        .filter_map(|(app, who)| Some((app, (*who)?))),
                )
                .filter(|(e, _)| **e == Evidence::None)
                .map(|(_, ((day, app), who))| MissingApp {
                    id: app.clone(),
                    day: *day,
                    entered: (who.created).map_or(*day, |at| at.date_naive().max(*day)),
                })
                .collect();
            let unread = match mail {
                None => 0,
                Some(_) if current => g.apps.len() - known.len(),
                Some(_) => g.apps.len() - known.len() + missing.len(),
            };
            let waiting = if current { missing } else { vec![] };
            let (mut uncertain, mut sources) = (0, BTreeSet::new());
            // 記録ありの根拠にしたメール → 名前がある応募者。
            let mut basis: BTreeMap<usize, BTreeSet<&str>> = BTreeMap::new();
            for (e, (_, who)) in results.iter().zip(&known) {
                match e {
                    Evidence::Check(n) | Evidence::Earlier(n) => {
                        uncertain += 1;
                        sources.insert(*n);
                    }
                    Evidence::Named(n) => {
                        basis.entry(*n).or_default().insert(&who.name);
                    }
                    Evidence::Told(n) => {
                        basis.entry(*n).or_default();
                    }
                    _ => {}
                }
            }
            let screened = count(Evidence::Screened);
            let consultant = deal.assignment.consultant.as_deref();
            let report = match mail {
                None => "unavailable",
                Some((m, _)) if !waiting.is_empty() => {
                    if consultant.is_some_and(|c| !m.logs(c)) {
                        "no_log"
                    } else {
                        "unreported"
                    }
                }
                _ if unread > 0 => "unread",
                _ if uncertain + screened > 0 => "check",
                _ => "done",
            };
            let sent = |n: usize| ApplicantReportMail {
                at: found[n].at.to_rfc3339(),
                days_ago: (today - found[n].at.date_naive()).num_days(),
                subject: found[n].subject.clone(),
                url: format!(
                    "https://app.hubspot.com/contacts/{portal}/record/0-49/{}",
                    found[n].id
                ),
                names: basis
                    .get(&n)
                    .into_iter()
                    .flatten()
                    .filter(|name| !name.is_empty())
                    .map(ToString::to_string)
                    .collect(),
                said: found[n].content.said.clone(),
            };
            // 知らせのメールか、記録ありの根拠にしたメールのうち、新しいほう。
            let last = last_report(&found).max(basis.keys().next_back().copied());
            // 並べ替え用: 記録が無い応募の、待たせている日数の合計。
            let waited: i64 = waiting.iter().map(|a| (today - a.day).num_days() + 1).sum();
            let since = waiting.iter().map(|a| a.day).min();
            let sheet_url = g.sheet.as_ref().and_then(|(_, url)| web_url(url));
            let row = ApplicantReportRow {
                deal_name: deal.record.value("dealname").map(str::to_owned),
                company: snapshot.companies.get(&id).and_then(|c| c.1.clone()),
                consultant: snapshot
                    .owners
                    .iter()
                    .find(|o| Some(o.id.as_str()) == consultant)
                    .map(|o| o.name.clone()),
                applications: g.apps.len(),
                latest_application: latest.to_string(),
                unreported: waiting.len(),
                unreported_since: since.map(|d| d.to_string()),
                unreported_days: since.map(|d| (today - d).num_days()),
                missing: waiting,
                screened,
                by_stage: count(Evidence::Stage),
                report,
                uncertain,
                basis_mails: basis.keys().rev().map(|n| sent(*n)).collect(),
                uncertain_mails: sources.iter().rev().map(|n| sent(*n)).collect(),
                unread,
                last_mail: last.map(sent),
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
            };
            Some((waited, row))
        })
        .collect();
    // 記録が無い応募がある案件を先に。その中は、待たせている日数の合計が大きい順、
    // 同じなら最後の報告から日が空いている順。
    let order = |r: &ApplicantReportRow| match r.report {
        "unreported" => 0,
        "no_log" => 1,
        "unread" | "unavailable" => 2,
        "check" if r.uncertain > 0 => 3,
        "check" => 4,
        _ => 5,
    };
    let quiet = |r: &ApplicantReportRow| r.last_mail.as_ref().map_or(i64::MAX, |m| m.days_ago);
    rows.sort_by(|(wa, a), (wb, b)| {
        order(a)
            .cmp(&order(b))
            .then_with(|| wb.cmp(wa))
            .then_with(|| quiet(b).cmp(&quiet(a)))
            .then_with(|| b.latest_application.cmp(&a.latest_application))
            .then_with(|| a.deal_id.cmp(&b.deal_id))
    });
    (rows.into_iter().map(|(_, row)| row).collect(), ended)
}

/// 報告の記録が見つからない応募。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MissingApp {
    pub id: String,
    /// 応募の日。
    pub day: NaiveDate,
    /// HubSpot に入った日（応募の日より前にはしない）。媒体からの取り込みは、応募の日より遅れることがある。
    pub entered: NaiveDate,
}
/// 報告の記録が見つからない応募がある案件（流れの見張り役に渡す。応募者の名前・メールの件名は入れない）。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UnreportedDeal {
    pub deal_id: String,
    pub deal_name: String,
    pub pipeline: String,
    pub stage: String,
    /// コンサル担当・取引の担当（HubSpot の担当者の番号）。
    pub consultant: String,
    pub owner: String,
    /// 記録が見つからない応募（応募の日の古い順）。
    pub missing: Vec<MissingApp>,
    /// 知らせのメールはあるが、この応募のことか決めきれない応募の数。
    pub uncertain: usize,
    /// ペルソナ外など、報告が要るかを担当が決める応募の数。
    pub screened: usize,
    pub sheet_url: Option<String>,
    pub sheet_from_other_deal: bool,
}
/// 報告の記録を確かめられなかった理由。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReportsUnread {
    /// 案件管理の読み取りがまだ無い（鍵が無い・起動の途中）。
    NoService,
    /// 応募の集計がまだ無い。
    Applications,
    /// いまのメールまで読めていない。
    Mails,
}
/// 画面の「記録が無い応募がある」（`unreported`）の行だけ。担当のメールが HubSpot に 1 通も無い案件
/// （`no_log`）は確かめられないので入れない。
fn unreported_deals(
    snapshot: &Snapshot,
    from: NaiveDate,
    today: NaiveDate,
    store: &Store,
) -> Vec<UnreportedDeal> {
    let all = OwnerQuery {
        owner_field: None,
        owner: Some("all".into()),
    };
    let (rows, _) = build(snapshot, &all, "", from, today, Some((store, true)), None);
    rows.into_iter()
        .filter(|r| r.report == "unreported")
        .filter_map(|r| {
            let deal = snapshot.deals.get(&r.deal_id)?;
            let get = |k: &str| deal.record.value(k).unwrap_or("").to_owned();
            let mut missing = r.missing;
            missing.sort_by(|a, b| (a.day, &a.id).cmp(&(b.day, &b.id)));
            Some(UnreportedDeal {
                deal_name: r.deal_name.unwrap_or_default(),
                pipeline: get("pipeline"),
                stage: get("dealstage"),
                consultant: deal.assignment.consultant.clone().unwrap_or_default(),
                owner: deal.assignment.hubspot_owner_id.clone().unwrap_or_default(),
                missing,
                uncertain: r.uncertain,
                screened: r.screened,
                sheet_url: r.sheet_url,
                sheet_from_other_deal: r.sheet_from_other_deal,
                deal_id: r.deal_id,
            })
        })
        .collect()
}
/// 報告の記録が見つからない応募がある案件と、応募の集計の時刻。
#[derive(Clone, Debug, Default)]
pub(crate) struct Unreported {
    pub deals: Vec<UnreportedDeal>,
    /// 応募の集計が古いときだけ、いつの集計か。そのあとの応募は入っていない。
    pub old_facts: Option<chrono::DateTime<chrono::FixedOffset>>,
}
/// 画面と同じ計算で、報告の記録が見つからない応募がある案件を返す（読み取りだけ）。
/// `from` は、今日から見て一番古い応募の日。取引・応募の集計がまだ無い、手元のメールが古いときは、
/// 読み終わるまで `wait` まで待つ。終わらなければ「無い」とは言わずに断る。
pub(crate) async fn unreported(
    internal: Vec<String>,
    wait: Duration,
    from: impl Fn(NaiveDate) -> NaiveDate,
) -> Result<Unreported, ReportsUnread> {
    let service = super::deal_access::registered().ok_or(ReportsUnread::NoService)?;
    unreported_with(&service, internal, wait, from).await
}
async fn unreported_with(
    service: &JobReadService,
    internal: Vec<String>,
    wait: Duration,
    from: impl Fn(NaiveDate) -> NaiveDate,
) -> Result<Unreported, ReportsUnread> {
    let until = Instant::now() + wait;
    loop {
        let view = owner_todo::work_view(service).await;
        let now = chrono::Utc::now();
        let mut why = ReportsUnread::Applications;
        // 取引の控えは、CRM から取引を保存するたびに捨てられる。無ければ、読み直しが終わるのを待つ。
        if let Some(snapshot) = view.snapshot.filter(|s| s.complete && !view.partial) {
            why = ReportsUnread::Mails;
            let today = owner_todo::today(now);
            let oldest = from(today).max(today - chrono::Duration::days(WATCH_DAYS));
            let mut found = None;
            service.report_mails.view(
                &service.hs,
                applicants_to_read(&snapshot, today),
                internal.clone(),
                |store, status| {
                    // 一番古い応募の日のメールまで読めているか
                    if status == Status::Ready && store.from().is_some_and(|d| d < oldest) {
                        found = Some(unreported_deals(&snapshot, oldest, today, store));
                    }
                },
            );
            if let Some(deals) = found {
                return Ok(Unreported {
                    deals,
                    old_facts: view
                        .facts_built_at
                        .filter(|at| now - *at > FACTS_OLD)
                        .map(|at| at.with_timezone(&crate::flow::detect::jst())),
                });
            }
        }
        if Instant::now() >= until {
            return Err(why);
        }
        tokio::time::sleep(Duration::from_secs(2).min(wait)).await;
    }
}

pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    require_tester_or_admin(&state, &session).await?;
    query.validate()?;
    let service = listings::service(&access)?;
    let view = owner_todo::work_view(service).await;
    let app = confirm_app(std::env::var("APPLICANT_MAIL_APP_URL").ok().as_deref());
    let mut body = ApplicantReportList {
        status: if view.failed { "failed" } else { "preparing" },
        days: RECENT_DAYS,
        rows: vec![],
        facts_built_at: view.facts_built_at.map(|t| t.to_rfc3339()),
        mail_status: "loading",
        mail_read_at: None,
        mail_from: None,
        ended_applications: 0,
        refresh_failed: view.failed,
        confirm_ready: app.is_some(),
    };
    // 応募の集計が無い間は 0 件と見せない。
    if let Some(snapshot) = view.snapshot.filter(|s| s.complete && !view.partial) {
        body.status = "ready";
        let today = owner_todo::today(chrono::Utc::now());
        let ids = applicants_to_read(&snapshot, today);
        let internal = state.config.allowed_domains.clone();
        // 手元のメールで答える（画面を待たせない。古ければ裏で読み直しが始まる）。
        service
            .report_mails
            .view(&service.hs, ids, internal, |store, status| {
                let readable = matches!(status, Status::Ready | Status::Stale | Status::Updating);
                body.mail_status = match status {
                    Status::Ready => "ready",
                    Status::Stale => "stale",
                    Status::Updating => "updating",
                    Status::Loading => "loading",
                    Status::Failed => "failed",
                };
                if readable {
                    body.mail_read_at = store.read_at().map(|t| t.to_rfc3339());
                    body.mail_from = store.from().map(|d| d.to_string());
                }
                let store = readable.then_some((store, status == Status::Ready));
                (body.rows, body.ended_applications) = build(
                    &snapshot,
                    &query,
                    &email,
                    screen_from(today),
                    today,
                    store,
                    app.as_deref(),
                );
            });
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
    /// 12/22 正午に見る。`people` は (応募, HubSpot に入った時刻, 名前, ステージ)、
    /// `mails` は (取引, 送った時刻, 件名, 本文)。
    fn store(people: &[[&str; 4]], mails: &[[&str; 4]]) -> Store {
        Store::for_test(day("2026-12-22"), people, mails)
    }
    fn run_all(
        s: &Snapshot,
        m: Option<&Store>,
        app: Option<&str>,
    ) -> (Vec<ApplicantReportRow>, usize) {
        run_at(s, m.map(|m| (m, true)), app)
    }
    fn run_at(
        s: &Snapshot,
        m: Option<(&Store, bool)>,
        app: Option<&str>,
    ) -> (Vec<ApplicantReportRow>, usize) {
        let all = OwnerQuery {
            owner_field: None,
            owner: Some("all".into()),
        };
        {
            let today = day("2026-12-22");
            build(s, &all, "a@example.test", screen_from(today), today, m, app)
        }
    }
    fn run(s: &Snapshot, m: Option<&Store>, app: Option<&str>) -> Vec<ApplicantReportRow> {
        run_all(s, m, app).0
    }
    const NEWS: &str = "【架空】応募者発生のご連絡";

    #[test]
    fn each_application_needs_its_own_news_after_it_arrived() {
        let mut s = Snapshot::default();
        let one = |s: &mut Snapshot, id: &str, app: &str, day: &str| {
            add(s, id, LIVE, "2026-10-01", "", &[(app, day)]);
        };
        // 7 日の窓: 16 日は入り、15 日は入らない
        add(
            &mut s,
            "1",
            LIVE,
            "2026-10-01",
            "",
            &[("a", "2026-12-16"), ("old", "2026-12-15")],
        );
        one(&mut s, "2", "b", "2026-12-20");
        one(&mut s, "3", "c", "2026-12-20");
        one(&mut s, "4", "d", "2026-12-20");
        one(&mut s, "5", "e", "2026-12-20");
        one(&mut s, "6", "f", "2026-12-20");
        // 1 人だけ知らせた案件
        add(
            &mut s,
            "7",
            LIVE,
            "2026-10-01",
            "",
            &[
                ("g", "2026-12-21"),
                ("h", "2026-12-21"),
                ("i", "2026-12-21"),
            ],
        );
        let at = "2026-12-20T10:00:00+09:00";
        let m = store(
            &[
                ["a", "2026-12-16T10:00:00+09:00", "架空 六郎", "応募受付"],
                ["b", at, "架空 一郎", "応募受付"],
                ["c", at, "架空 二郎", "応募受付"],
                ["d", at, "架空 三郎", "面接日確定"],
                ["e", at, "架空 四郎", "ペルソナ外"],
                ["f", at, "架空 五郎", "応募受付"],
                ["g", "2026-12-21T10:00:00+09:00", "合成 花子", "応募受付"],
                ["h", "2026-12-21T10:00:00+09:00", "見本 次郎", "応募受付"],
                ["i", "2026-12-21T10:00:00+09:00", "例示 三郎", "応募受付"],
            ],
            &[
                // 応募より前の知らせと、休業のお知らせは根拠にしない
                ["1", "2026-12-10T09:00:00+09:00", NEWS, ""],
                [
                    "1",
                    "2026-12-18T09:00:00+09:00",
                    "年末年始の応募者対応について",
                    "休業中に応募が発生しました場合は",
                ],
                ["2", "2026-12-20T10:05:00+09:00", NEWS, ""],
                ["3", "2026-12-20T09:55:00+09:00", NEWS, ""],
                // 面接の連絡は、応募の知らせではない
                [
                    "6",
                    "2026-12-21T09:00:00+09:00",
                    "Re: 【架空】応募者発生のご連絡",
                    "面接の日程を承知しました。",
                ],
                [
                    "7",
                    "2026-12-21T11:00:00+09:00",
                    "【架空】書類提出",
                    "合成様の履歴書をお送りします。",
                ],
            ],
        );
        let got: Vec<_> = run(&s, Some(&m), None)
            .into_iter()
            .map(|r| (r.deal_id, r.report, r.unreported, r.by_stage, r.screened))
            .collect();
        let row =
            |id: &str, report, n, stage, screened| (id.to_owned(), report, n, stage, screened);
        assert_eq!(
            got,
            [
                // 待たせている日数の合計: 1 は 7 日、7 は 2 日 × 2 件、6 は 3 日
                row("1", "unreported", 1, 0, 0),
                row("7", "unreported", 2, 0, 0),
                row("6", "unreported", 1, 0, 0),
                row("3", "check", 0, 0, 0),
                row("5", "check", 0, 0, 1),
                row("4", "done", 0, 1, 0),
                row("2", "done", 0, 0, 0),
            ]
        );
        // メールを読めていないときは、記録が無いのではなく見られない
        assert!(run(&s, None, None)
            .iter()
            .all(|r| r.report == "unavailable" && r.unreported == 0));
    }

    #[test]
    fn a_consultant_without_any_logged_mail_cannot_be_checked() {
        let mut s = Snapshot::default();
        add(&mut s, "1", LIVE, "2026-10-01", "", &[("a", "2026-12-20")]);
        s.deals.get_mut("1").unwrap().assignment.consultant = Some("77".into());
        let people = [["a", "2026-12-20T10:00:00+09:00", "架空 一郎", "応募受付"]];
        let mut m = store(&people, &[]);
        let row = &run(&s, Some(&m), None)[0];
        assert_eq!((row.report, row.unreported), ("no_log", 1));
        m.log_for_test("77");
        assert_eq!(run(&s, Some(&m), None)[0].report, "unreported");
    }

    /// 流れの見張り役に渡す分は、画面の「記録が無い応募」の行・件数と同じで、応募者の名前を含まない。
    #[test]
    fn the_flow_gets_the_same_applications_as_the_screen() {
        let mut s = Snapshot::default();
        let apps = [
            ("b", "2026-12-21"),
            ("a", "2026-12-20"),
            ("told", "2026-12-19"),
            ("new", "2026-12-22"),
        ];
        add(&mut s, "1", LIVE, "2026-10-01", SHEET, &apps);
        add(&mut s, "2", LIVE, "2026-10-01", "", &[("c", "2026-12-20")]);
        s.deals.get_mut("2").unwrap().assignment.consultant = Some("77".into());
        let people = [
            ["a", "2026-12-20T10:00:00+09:00", "架空 一郎", "応募受付"],
            ["b", "2026-12-21T10:00:00+09:00", "合成 花子", "応募受付"],
            ["told", "2026-12-19T10:00:00+09:00", "見本 次郎", "応募受付"],
            ["c", "2026-12-20T10:00:00+09:00", "例示 三郎", "応募受付"],
        ];
        let news = ["1", "2026-12-19T11:00:00+09:00", NEWS, ""];
        let m = store(&people, &[news]);
        let got = unreported_deals(&s, day("2026-12-16"), day("2026-12-22"), &m);
        // 担当のメールが 1 通も無い 2 は、確かめられないので入れない
        assert_eq!(got.len(), 1);
        let screen = run(&s, Some(&m), None);
        let row = screen.iter().find(|r| r.deal_id == "1").unwrap();
        assert_eq!(got[0].missing.len(), row.unreported);
        assert_eq!(
            got[0].missing,
            [
                ("a", "2026-12-20", "2026-12-20"),
                ("b", "2026-12-21", "2026-12-21")
            ]
            .map(|(id, d, entered)| MissingApp {
                id: id.into(),
                day: day(d),
                entered: day(entered),
            })
        );
        assert_eq!(got[0].sheet_url.as_deref(), Some(SHEET));
        assert!(!format!("{got:?}").contains("架空 一郎"));
    }

    /// 取引の控えが無い（CRM の保存で捨てられた直後など）ときは、読み終わるまで待って返す。
    #[tokio::test]
    async fn the_flow_waits_until_the_deals_are_read_again() {
        let service = JobReadService::with_base("t".into(), "http://127.0.0.1:9".into()).unwrap();
        let today = owner_todo::today(chrono::Utc::now());
        let old = (today - chrono::Duration::days(9)).to_string();
        let mut s = Snapshot::default();
        s.complete = true;
        add(&mut s, "1", LIVE, "2026-10-01", SHEET, &[("a", &old)]);
        let at = format!("{old}T10:00:00+09:00");
        let people = [["a", at.as_str(), "架空 一郎", "応募受付"]];
        service
            .report_mails
            .set_for_test(Store::for_test(today, &people, &[]));
        let wait = Duration::from_millis(50);
        let from = |t: NaiveDate| t - chrono::Duration::days(9);
        // まだ無い
        let r = unreported_with(&service, vec![], wait, from).await;
        assert_eq!(r.unwrap_err(), ReportsUnread::Applications);
        let later = service.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let built = chrono::Utc::now() - chrono::Duration::hours(4);
            owner_todo::set_work_for_test(&later, s, built).await;
        });
        let r = unreported_with(&service, vec![], Duration::from_secs(10), from)
            .await
            .unwrap();
        // 画面の 7 日より前の応募でも、求めた日からなら出る
        assert_eq!(r.deals.len(), 1);
        assert_eq!(r.deals[0].missing[0].id, "a");
        // 4 時間前の集計なので、いつの分かが付く
        assert!(r.old_facts.is_some());
        // 求めた日より前の応募は出ない
        let r = unreported_with(&service, vec![], wait, |t| t)
            .await
            .unwrap();
        assert!(r.deals.is_empty());
    }

    #[test]
    fn old_mail_never_says_that_there_is_no_record() {
        let mut s = Snapshot::default();
        let apps = [("a", "2026-12-20"), ("new", "2026-12-22")];
        add(&mut s, "1", LIVE, "2026-10-01", "", &apps);
        let people = [["a", "2026-12-20T10:00:00+09:00", "架空 一郎", "応募受付"]];
        let m = store(&people, &[]);
        let row = |m| {
            let r = &run_at(&s, Some(m), None).0[0];
            (r.report, r.unreported, r.unread)
        };
        // 最後に読めたあとに入った応募は、記録が無いとは言わない
        assert_eq!(row((&m, true)), ("unreported", 1, 1));
        assert_eq!(row((&m, false)), ("unread", 0, 2));
        let news = ["1", "2026-12-20T11:00:00+09:00", NEWS, ""];
        assert_eq!(row((&store(&people, &[news]), false)), ("unread", 0, 1));
    }

    #[test]
    fn undecided_applications_show_the_mail_to_read() {
        let mut s = Snapshot::default();
        let apps = [("a", "2026-12-20"), ("b", "2026-12-20")];
        add(&mut s, "1", LIVE, "2026-10-01", "", &apps);
        let at = "2026-12-20T10:00:00+09:00";
        let people = [
            ["a", at, "架空 一郎", "応募受付"],
            ["b", at, "合成 花子", "応募受付"],
        ];
        let news = [
            "1",
            "2026-12-20T11:00:00+09:00",
            NEWS,
            "1名の応募が発生しました。",
        ];
        let r = &run(&s, Some(&store(&people, &[news])), None)[0];
        assert_eq!((r.report, r.uncertain, r.unreported), ("check", 2, 0));
        assert_eq!(r.uncertain_mails[0].subject, NEWS);
        assert!(r.uncertain_mails[0].url.ends_with("/record/0-49/0"));
    }

    #[test]
    fn a_record_shows_its_mail_even_when_it_is_not_news() {
        let mut s = Snapshot::default();
        add(&mut s, "1", LIVE, "2026-10-01", "", &[("a", "2026-12-20")]);
        let people = [["a", "2026-12-20T10:00:00+09:00", "合成 花子", "応募受付"]];
        let papers = "【架空】書類提出";
        let body = "合成様の履歴書をお送りします。";
        let later = "2026-12-22T09:00:00+09:00";
        let mails = [
            ["1", "2026-12-21T09:00:00+09:00", papers, body],
            ["1", later, "Re: 原稿の件", "応募の条件を直しました。"],
        ];
        let r = &run(&s, Some(&store(&people, &mails)), None)[0];
        assert_eq!((r.report, r.basis_mails.len()), ("done", 1));
        assert_eq!(r.basis_mails[0].subject, papers);
        assert_eq!(r.basis_mails[0].names, ["合成 花子"]);
        assert_eq!(r.last_mail.as_ref(), Some(&r.basis_mails[0]));
        // 応募の知らせでないメールだけなら、最後の報告に出さない
        let r = &run(&s, Some(&store(&people, &mails[1..])), None)[0];
        assert_eq!((r.report, &r.last_mail), ("unreported", &None));
    }

    #[test]
    fn an_application_on_two_contracts_belongs_to_the_live_one_and_uses_the_known_sheet() {
        let mut s = Snapshot::default();
        let ended = ENDED_STAGES[0];
        let apps = [("a", "2026-12-20"), ("b", "2026-12-21")];
        add(&mut s, "1", ended, "2026-01-01", SHEET, &apps);
        add(&mut s, "2", LIVE, "2026-07-01", "", &apps);
        // 終わった契約だけに付く応募は出さない
        add(
            &mut s,
            "3",
            ended,
            "2026-01-01",
            SHEET,
            &[("c", "2026-12-21")],
        );
        for id in ["1", "2", "3"] {
            s.companies.insert(id.into(), ("c1".into(), None));
        }
        let app = Some("https://script.google.com/macros/s/fictional/exec");
        let at = "2026-12-22T08:00:00+09:00";
        // 前の契約に付いたメールも、取引に付いていないが本文に同じシートがあるメールも見る
        for m in [
            ["1", at, NEWS, "2名の応募が発生しました。"],
            ["", at, NEWS, &format!("2名の応募が発生しました。{SHEET}")],
        ] {
            let people = [
                ["a", "2026-12-20T10:00:00+09:00", "架空 一郎", ""],
                ["b", "2026-12-21T10:00:00+09:00", "合成 花子", ""],
            ];
            let (rows, ended) = run_all(&s, Some(&store(&people, &[m])), app);
            assert_eq!((rows.len(), ended), (1, 1));
            let r = &rows[0];
            assert_eq!(
                (r.deal_id.as_str(), r.applications, r.report),
                ("2", 2, "done")
            );
            assert_eq!(r.last_mail.as_ref().unwrap().days_ago, 0);
            assert!(r.sheet_from_other_deal);
            assert_eq!(r.sheet_url.as_deref(), Some(SHEET));
            assert_eq!(
                r.confirm_url.as_deref(),
                Some("https://script.google.com/macros/s/fictional/exec?sheet=fictionalSheet_000000000001")
            );
        }
    }

    #[test]
    fn a_sheet_of_another_company_is_never_linked() {
        let app = Some("https://script.google.com/macros/s/fictional/exec");
        let mut s = Snapshot::default();
        let apps = [("a", "2026-12-20")];
        add(&mut s, "1", LIVE, "2026-01-01", SHEET, &apps);
        add(&mut s, "2", LIVE, "2026-07-01", "", &apps);
        let m = store(
            &[["a", "2026-12-20T10:00:00+09:00", "架空 一郎", ""]],
            &[["1", "2026-12-21T09:00:00+09:00", NEWS, ""]],
        );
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
            assert_eq!(r.report, "unreported");
        }
        s.companies.insert("1".into(), ("c2".into(), None));
        let r = &run(&s, Some(&m), app)[0];
        assert_eq!(r.sheet_url.as_deref(), Some(SHEET));
        assert_eq!((r.sheet_problem, r.report), (None, "done"));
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
