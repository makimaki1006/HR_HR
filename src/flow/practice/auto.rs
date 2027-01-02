//! 練習の取引だけで、決まった時が来た文を自動で送る (`FLOW_PRACTICE_MAIL=auto`。既定は切)。
//!
//! 2 分おきに練習の一覧の取引を読み、送る時が来ていて、まだ送っていない文を [`mail::send`] (門) で送る。
//!
//! | 文 | いつ | だれから |
//! |---|---|---|
//! | 前日の知らせ | 商談の前の営業日の 9 時 | 取引の担当 |
//! | 担当の挨拶と初回 MTG の案内 (1 通) | 担当・日時の記録・その日時の Zoom の会議がそろったらすぐ。契約種別が「継続契約」「再契約」と知らない値なら送らない | コンサル担当 |
//! | 応募の受付 | 取引の求人に応募が入ったらすぐ。夜も休みも (仮) | コンサル担当 (仮) |
//!
//! - 商談の案内は、ここでは送らない (アポの引き渡しが、会議を作った後に [`mail::send`] を呼ぶ)
//! - 前日の知らせは、案内を送った商談だけ。案内が日時の確認を兼ねていれば送らない
//! - 送る時は練習の日付で見る ([`store::now_at`])。記録の時刻と、やり直しの間は実際の時計
//! - 材料が 1 つでも欠ける・読めないときは送らない。推測で埋めず、理由を練習の画面の記録に 1 回だけ残す
//! - 「できなかった」(確かに送っていない) は、10 分あけて 3 回まで。その後は、オーナーが練習の画面で「もう一度送る」を押す ([`resend`])
//! - 「分からない」は送り直さない
//! - 応募の受付は、同じ応募が練習の取引 2 つに付いていても 1 通だけ

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use serde_json::Value;

use super::config::PracticeEnv;
use super::gate::{Gate, Stopped};
use super::letters::{self, Customer, Me, Slot, Us};
use super::mail::{self, first_mtg_turn, Errand, Letter, Turn, FIRST_MTG};
use super::store::{self, LogRow, PracticeDeal};
use crate::flow::actions::{FlowActionState, BY_AUTO};
use crate::flow::detect::{jst, parse_hubspot_time, BusinessCalendar};
use crate::flow::drafts::{cs_assigned, split_meeting_id};
use crate::flow::records::{self, FIRST_MTG_AT};
use crate::flow::rules::CONTRACT_TYPE;
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const SWITCH: &str = "FLOW_PRACTICE_MAIL";
const MAIL: &str = "practice_mail";
const TICK: Duration = Duration::from_secs(120);
/// 初回 MTG の案内を送る契約種別。空も新しい契約とみなして送り、そうみなしたことを記録に出す。
/// ほか (続きの契約・知らない値) には送らず、理由を記録に出す
const NEW_CONTRACT: [&str; 3] = ["新規契約", "CS - 新規契約深耕", "CS - 新規契約紹介"];
/// 続きの契約の種別
const RENEWAL: [&str; 2] = ["継続契約", "再契約"];
const ASSUMED: &str = "契約種別が空なので、新しい契約とみなして送ります";
/// 朝の文を送る時間 (9 時から 19 時まで。前の営業日に送れなかった分も、この時間だけ)
const HOURS: std::ops::Range<u32> = 9..19;
const MINUTES: u32 = 60;
const FIRST_MINUTES: u32 = 90;
const MAX_TRIES: usize = 3;
const RETRY_MINUTES: i64 = 10;
const PROPERTIES: &[&str] = &[
    "hubspot_owner_id",
    "consultant",
    CONTRACT_TYPE,
    "scheduled_business_meeting_date",
    "bpo_23",
    "jikan",
];

/// 契約種別の欄だけで見て、初回 MTG の案内を送らない理由 (送るなら None)
pub(super) fn not_new(contract_type: &str) -> Option<String> {
    if contract_type.is_empty() || NEW_CONTRACT.contains(&contract_type) {
        None
    } else if RENEWAL.contains(&contract_type) {
        Some(format!(
            "契約種別が「{contract_type}」なので、初回 MTG の案内は送りません"
        ))
    } else {
        Some(format!(
            "契約種別「{contract_type}」が新しい契約か分からないので、初回 MTG の案内を止めています。HubSpot の契約種別を確かめてください"
        ))
    }
}

/// 応募 1 件 (練習で許したアドレスのものだけ)
#[derive(Debug, Clone, Default)]
pub(super) struct Applicant {
    pub id: String,
    pub name: String,
    pub email: String,
    pub job: String,
}

/// 取引 1 件の、文の材料
#[derive(Debug, Clone, Default)]
pub(super) struct Facts {
    pub customer: Option<Customer>,
    /// `customer` が無い理由
    pub no_customer: String,
    /// 取引の担当 (商談に出る人)
    pub sales: Option<Me>,
    /// コンサル担当
    pub cs: Option<Me>,
    /// 商談の日 (時刻が読めないときも入る)
    pub meeting_day: Option<NaiveDate>,
    pub meeting_at: Option<NaiveDateTime>,
    /// 契約種別 (空のこともある)
    pub contract_type: String,
    pub first_at: Option<NaiveDateTime>,
    /// 初回 MTG の日時を入れた時刻
    pub first_saved: Option<DateTime<FixedOffset>>,
    pub applicants: Vec<Applicant>,
    /// この取引のメールと会議の記録 (新しい順)
    pub log: Vec<LogRow>,
    /// ほかの取引から送った (かもしれない) 応募の受付の名前
    pub sent_elsewhere: BTreeSet<String>,
}

/// 送る時が来ている文 1 つ
pub(super) enum Item {
    Ready(Errand, Box<Letter>),
    /// 材料が足りない (用件の名前, 理由)
    Wait(String, String),
}

fn started(r: &LogRow) -> Option<DateTime<FixedOffset>> {
    parse_hubspot_time(&r.started_at).map(|t| t.with_timezone(&jst()))
}

impl Facts {
    fn rows(&self, kind: &'static str) -> impl Iterator<Item = &LogRow> {
        self.log.iter().filter(move |r| r.drafter == kind)
    }

    fn mails(&self, name: &str) -> Vec<&LogRow> {
        (self.rows(MAIL)).filter(|r| r.draft_id == name).collect()
    }

    /// まだ送っていない (「できなかった」は間をあけて 3 回まで)。`real` は実際の今
    fn open(&self, errand: &Errand, real: DateTime<FixedOffset>) -> bool {
        let past = self.mails(&errand.name());
        past.len() < MAX_TRIES
            && past.iter().all(|r| {
                r.state == FlowActionState::Failed
                    && started(r).is_some_and(|t| (real - t).num_minutes() >= RETRY_MINUTES)
            })
    }

    /// 送る人と受け取る人。足りなければ、その理由を全部
    fn pair<'a>(
        &'a self,
        from: &'a Option<Me>,
        label: &str,
    ) -> Result<(&'a Me, &'a Customer), String> {
        let mut why = Vec::new();
        if from.is_none() {
            why.push(format!("{label}が空か、名前かメールを読めません"));
        }
        if self.customer.is_none() {
            why.push(self.no_customer.clone());
        }
        from.as_ref()
            .zip(self.customer.as_ref())
            .ok_or(why.join("。"))
    }

    /// 商談の前日の知らせ。案内が兼ねているときは `Ok(None)`
    fn day_before(&self, us: &Us) -> Result<Option<(Errand, Letter)>, String> {
        let at = self.meeting_at.ok_or("商談の時刻が空か、読めません")?;
        // 日時が変わっていれば、新しい日時の案内が出るまで送らない
        let invites = self.mails(&Errand::Invite(at).name());
        let Some(sent) = invites.iter().find(|r| r.state == FlowActionState::Done) else {
            return match invites.first().map(|r| r.state) {
                Some(FlowActionState::Reserved) => Ok(None),
                Some(FlowActionState::Unknown) => {
                    Err("案内が届いたか分からないままです。この画面で結果を入れてください".into())
                }
                _ => Err("この日時の商談の案内を、まだ送れていません".into()),
            };
        };
        if sent.summary.contains(letters::CHANGE) {
            return Ok(None);
        }
        let url = (sent.summary.lines())
            .find_map(|l| l.strip_prefix("URL："))
            .filter(|u| u.starts_with("https://"))
            .ok_or("送った案内に、会議の URL が見つかりません")?;
        let (me, to) = self.pair(&self.sales, "取引の担当")?;
        let slot = Slot {
            at,
            minutes: MINUTES,
            url: url.into(),
        };
        let l = letters::day_before(us, me, to, &slot);
        Ok(Some((Errand::DayBefore(at), l)))
    }

    /// 初回 MTG の案内。日時を入れた直後で会議がまだのときは `Ok(None)`
    fn first_mtg(
        &self,
        us: &Us,
        survey: Option<&str>,
        at: NaiveDateTime,
        real: DateTime<FixedOffset>,
    ) -> Result<Option<(Errand, Letter)>, String> {
        if let Some(why) = not_new(&self.contract_type) {
            return Err(why);
        }
        let (me, to) = self.pair(&self.cs, "コンサル担当")?;
        // 選び直す前の担当の会議は使わない (相手の欄は「持ち主 / ゲスト …」)
        let made: Vec<_> = (self.rows("practice_meeting"))
            .filter(|r| split_meeting_id(&r.draft_id).is_some_and(|(_, t)| t == at))
            .filter(|r| r.to.split(" / ").next() == Some(me.email.as_str()))
            .collect();
        let url = (made.iter())
            .filter(|r| r.state == FlowActionState::Done)
            .map(|r| r.made.clone())
            .find(|u| u.starts_with("https://"));
        let Some(url) = url else {
            if made.iter().any(|r| r.state == FlowActionState::Done) {
                return Err("この日時の会議の URL が、記録に見つかりません".into());
            }
            if made.iter().any(|r| r.state == FlowActionState::Unknown) {
                return Err(
                    "会議ができたか分からないままです。この画面で結果を入れてください".into(),
                );
            }
            let just = (self.first_saved).is_some_and(|t| (real - t).num_minutes() < RETRY_MINUTES);
            return if just {
                Ok(None)
            } else {
                Err("いまの担当が持つ、この日時の Zoom の会議が、まだありません".into())
            };
        };
        let slot = Slot {
            at,
            minutes: FIRST_MINUTES,
            url,
        };
        let (errand, change) = match first_mtg_turn(&self.log, at, &me.name, &slot.url) {
            Turn::Send(e, c) => (e, c),
            Turn::Same => return Ok(None),
            Turn::Unsure => {
                return Err(
                    "前に出した案内が届いたか分からないままなので、選び直した分の案内を止めています。この画面で結果を入れてください"
                        .into(),
                )
            }
        };
        let l = letters::first_mtg(us, me, to, &slot, change, survey);
        Ok(Some((errand, l)))
    }

    /// 契約種別が空なのに送るところで、そのことをまだ記録に出していない
    fn assumes_new(&self, errand: &Errand) -> bool {
        matches!(errand, Errand::FirstMtg(..))
            && self.contract_type.is_empty()
            && self.rows(store::NOTE).next().is_none()
    }

    /// 送る時が来ている文と、材料が足りず送れない文 (送ったかどうかは見ない)。
    /// `now` は練習の時計、`real` は実際の時計。`any_hour` は、オーナーが押したとき (朝の文も、時間によらず出す)
    pub fn plan(
        &self,
        us: &Us,
        survey: Option<&str>,
        cal: &BusinessCalendar,
        now: DateTime<FixedOffset>,
        real: DateTime<FixedOffset>,
        any_hour: bool,
    ) -> Vec<Item> {
        let mut out = Vec::new();
        let mut add = |name: String, r: Result<Option<(Errand, Letter)>, String>| match r {
            Ok(Some((e, l))) => out.push(Item::Ready(e, Box::new(l))),
            Ok(None) => {}
            Err(why) => out.push(Item::Wait(name, why)),
        };
        let naive = now.naive_local();
        let today = now.date_naive();
        let office = any_hour || HOURS.contains(&now.hour());

        if let Some(day) = self.meeting_at.map(|t| t.date()).or(self.meeting_day) {
            let from = cal.sub(day, 1);
            let ahead = self.meeting_at.map_or(today <= day, |t| naive < t);
            if office && today >= from && ahead {
                let name = (self.meeting_at)
                    .map_or("前日の知らせ".into(), |t| Errand::DayBefore(t).name());
                add(name, self.day_before(us));
            }
        }
        if let Some(at) = self.first_at.filter(|t| *t > naive) {
            // 前の案内の名前で記録すると、送った後の理由が出ない
            let n = (self.rows(MAIL))
                .filter(|r| r.draft_id.starts_with(FIRST_MTG) && r.state != FlowActionState::Failed)
                .count();
            add(
                Errand::FirstMtg(at, n).name(),
                self.first_mtg(us, survey, at, real),
            );
        }
        for a in &self.applicants {
            let errand = Errand::Applied(a.id.clone());
            let name = errand.name();
            // 同じ応募が練習の取引 2 つに付いていても、受付は 1 通だけ
            if self.sent_elsewhere.contains(&name) {
                continue;
            }
            let l = if a.name.is_empty() || a.job.is_empty() {
                Err("応募者の名前か、求人の名前が空です".into())
            } else {
                (self.pair(&self.cs, "コンサル担当")).map(|(me, to)| {
                    let l = letters::applied(us, me, &a.name, &a.email, &to.company, &a.job);
                    Some((errand, l))
                })
            };
            add(name, l);
        }
        out
    }

    /// 送る時が来ていて、まだ送っていない文
    pub fn due(
        &self,
        us: &Us,
        survey: Option<&str>,
        cal: &BusinessCalendar,
        now: DateTime<FixedOffset>,
        real: DateTime<FixedOffset>,
    ) -> Vec<(Errand, Letter)> {
        (self.plan(us, survey, cal, now, real, false).into_iter())
            .filter_map(|i| match i {
                Item::Ready(e, l) if self.open(&e, real) => Some((e, *l)),
                _ => None,
            })
            .collect()
    }

    /// 送る時が来ているのに送れない文 (名前, 理由)。前に残した理由と同じなら出さない
    pub fn waits(
        &self,
        us: &Us,
        survey: Option<&str>,
        cal: &BusinessCalendar,
        now: DateTime<FixedOffset>,
        real: DateTime<FixedOffset>,
    ) -> Vec<(String, String)> {
        (self.plan(us, survey, cal, now, real, false).into_iter())
            .filter_map(|i| match i {
                Item::Wait(name, why) => Some((name, why)),
                Item::Ready(..) => None,
            })
            .filter(|(name, why)| {
                let sent = (self.mails(name).iter()).any(|r| r.state != FlowActionState::Failed);
                !sent && !noted(&self.log, name, why, None)
            })
            .collect()
    }
}

/// 一番新しい「送れない理由」が同じか。`day` を渡すと、その日に残した分だけを見る
fn noted(log: &[LogRow], name: &str, why: &str, day: Option<NaiveDate>) -> bool {
    (log.iter())
        .find(|r| r.drafter == store::WAIT && r.draft_id == name)
        .is_some_and(|r| {
            r.result.ends_with(why)
                && day.is_none_or(|d| started(r).is_some_and(|t| t.date_naive() == d))
        })
}

fn prop(p: &BTreeMap<String, Option<String>>, k: &str) -> Option<String> {
    let v = p.get(k)?.as_deref()?.trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// 取引の番号の担当者 (名前とメールの両方が読めたときだけ)
async fn person(hs: &HubSpotClient, id: Option<String>) -> Result<Option<Me>, HubSpotError> {
    let Some(id) = id else { return Ok(None) };
    let v: Value = match hs.owner_by_id(&id, false).await {
        Ok(v) => v,
        Err(HubSpotError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let email = v["email"].as_str().unwrap_or("").trim().to_string();
    Ok(cs_assigned::owner_name_of(&v)
        .filter(|_| !email.is_empty())
        .map(|name| Me { name, email }))
}

/// 材料を読む。読めなければ `Err` (次の回でやり直す)
async fn read(
    gate: &Gate,
    hs: &HubSpotClient,
    deal: &PracticeDeal,
    rows: Vec<LogRow>,
) -> Result<Facts, String> {
    // ほかの取引の行は、応募の受付だけが混ざっている
    let (log, others): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.deal_id == deal.id);
    let e = |e: HubSpotError| e.to_string();
    let allowed = |a: &str| (gate.env().addresses.as_ref()).is_some_and(|s| s.contains(a));
    let (mut r, assoc) = hs
        .get_object_with_associations("deals", &deal.id, PROPERTIES, &["contacts", "companies"])
        .await
        .map_err(e)?;
    deal.overlay(&mut r.properties);
    let get = |k: &str| prop(&r.properties, k);

    let company = (cs_assigned::first_company(hs, &assoc).await).map_err(|e| e.0)?;
    let ids: Vec<String> = (assoc.get("contacts").iter())
        .flat_map(|(refs, _)| refs.iter().map(|r| r.id.clone()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let contacts = hs
        .batch_read("contacts", &ids, &["lastname", "firstname", "email"])
        .await
        .map_err(e)?;
    // 顧客役が 1 人に決まるときだけ
    let people = contacts.iter().filter_map(|c| {
        let email = prop(&c.properties, "email").filter(|a| allowed(a))?;
        let name = ["lastname", "firstname"].map(|k| prop(&c.properties, k));
        Some((
            name.into_iter().flatten().collect::<Vec<_>>().join(" "),
            email,
        ))
    });
    let people: Vec<(String, String)> = people.collect();
    let mut why = Vec::new();
    if company.is_none() {
        why.push("取引の会社の名前が空か、どの会社か決まりません");
    }
    match people.len() {
        0 => why.push("練習で許したアドレスの担当者（コンタクト）が、取引に付いていません"),
        1 => {}
        _ => why.push("練習で許したアドレスの担当者（コンタクト）が、2 人以上付いています"),
    }
    let customer = match (company, people.as_slice()) {
        (Some(company), [(person, email)]) => Some(Customer {
            company,
            person: person.clone(),
            email: email.clone(),
        }),
        _ => None,
    };

    let day = get("scheduled_business_meeting_date")
        .or_else(|| get("bpo_23"))
        .and_then(|s| parse_hubspot_time(&s))
        .map(|t| t.date_naive());
    let minutes = get("jikan").and_then(|s| crate::deal_note::link::parse_jikan(&s));
    let meeting_at =
        (day.zip(minutes)).map(|(d, m)| d.and_time(NaiveTime::MIN) + chrono::Duration::minutes(m));
    let audit = gate.audit().map_err(|e| e.0)?;
    let first =
        (records::of_deal(audit, &deal.id).await?.into_iter()).find(|v| v.kind == FIRST_MTG_AT);
    Ok(Facts {
        customer,
        no_customer: why.join("。"),
        sales: person(hs, get("hubspot_owner_id")).await.map_err(e)?,
        cs: person(hs, get("consultant")).await.map_err(e)?,
        meeting_day: day,
        meeting_at,
        contract_type: get(CONTRACT_TYPE).unwrap_or_default(),
        first_at: first.as_ref().and_then(|v| records::date_time(&v.value)),
        first_saved: (first.as_ref())
            .and_then(|v| parse_hubspot_time(&v.at))
            .map(|t| t.with_timezone(&jst())),
        applicants: applicants(hs, deal, allowed).await.map_err(e)?,
        sent_elsewhere: (others.into_iter())
            .filter(|r| r.state != FlowActionState::Failed)
            .map(|r| r.draft_id)
            .collect(),
        log,
    })
}

/// 取引の求人への応募のうち、練習の一覧に足した後に入り、許したアドレスのもの
async fn applicants(
    hs: &HubSpotClient,
    deal: &PracticeDeal,
    allowed: impl Fn(&str) -> bool,
) -> Result<Vec<Applicant>, HubSpotError> {
    let ids = |m: std::collections::HashMap<String, Vec<String>>| {
        let all: std::collections::BTreeSet<String> = m.into_values().flatten().collect();
        all.into_iter().collect::<Vec<_>>()
    };
    let listings = ids(hs
        .batch_association_ids_strict("deals", "0-420", std::slice::from_ref(&deal.id))
        .await?);
    if listings.is_empty() {
        return Ok(vec![]);
    }
    let apps = ids(hs
        .batch_association_ids_strict("0-420", "0-421", &listings)
        .await?);
    let rows = hs
        .batch_read(
            "0-421",
            &apps,
            &[
                "ouboshashimei",
                "meeruadoresu",
                "oubosaki_kyuujin_title",
                "hs_createdate",
            ],
        )
        .await?;
    let since = parse_hubspot_time(&deal.added_at);
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let get = |k: &str| prop(&r.properties, k);
            let created = get("hs_createdate").and_then(|s| parse_hubspot_time(&s));
            if since.is_none() || created < since {
                return None;
            }
            Some(Applicant {
                email: get("meeruadoresu").filter(|a| allowed(a))?,
                name: get("ouboshashimei").unwrap_or_default(),
                job: get("oubosaki_kyuujin_title").unwrap_or_default(),
                id: r.id,
            })
        })
        .collect())
}

/// 周回と「もう一度送る」が同時に動くと、応募の受付が取引 2 つから出うるので、1 取引ずつにする
static ONE_BY_ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const UNREAD: &str = "材料の読み取り";

/// 1 回分。送る時が来た文を送り、材料が足りず送れない文は理由を 1 回だけ記録に残す
pub(super) async fn tick(
    gate: &Gate,
    us: &Us,
    survey: Option<&str>,
    cal: &BusinessCalendar,
) -> Result<(), String> {
    let audit = gate.audit().map_err(|e| e.0)?;
    let hs = gate.hubspot().map_err(|e| e.0)?.background();
    let s = store::load(audit).await?;
    if s.stopped || s.deals.is_empty() {
        return Ok(());
    }
    let (now, real) = (store::now_at(s.clock), store::now_at(None));
    for deal in &s.deals {
        let _one = ONE_BY_ONE.lock().await;
        let log = store::mail_log(audit, &deal.id, real.to_utc()).await?;
        let facts = match read(gate, &hs, deal, log.clone()).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "flow: 練習の文の材料を読めませんでした");
                let why = "HubSpot か記録を読めず、送る文があるかを確かめられませんでした。次の回でまた読みます";
                // 読めないのは一時的なことが多いので、1 日 1 回まで
                if !noted(&log, UNREAD, why, Some(real.date_naive())) {
                    store::log_note(audit, &deal.id, store::WAIT, UNREAD, why).await;
                }
                continue;
            }
        };
        for (name, why) in facts.waits(us, survey, cal, now, real) {
            store::log_note(audit, &deal.id, store::WAIT, &name, &why).await;
        }
        for (errand, letter) in facts.due(us, survey, cal, now, real) {
            if facts.assumes_new(&errand) {
                store::log_note(audit, &deal.id, store::NOTE, &errand.name(), ASSUMED).await;
            }
            if let Err(Stopped(why)) = mail::send(gate, &deal.id, &errand, letter, BY_AUTO).await {
                tracing::info!(why, "flow: 練習の文を送りませんでした");
            }
        }
    }
    Ok(())
}

/// 「もう一度送る」を出す文か (この周回が送る文だけ。商談の案内はアポの引き渡しが送る)
pub(super) fn can_resend(draft_id: &str) -> bool {
    ["前日の知らせ@", "初回MTGの案内@", "応募の受付 "]
        .iter()
        .any(|p| draft_id.starts_with(p))
}

/// 「できなかった」文を、オーナーが押してもう一度送る。文は今の材料で作り直し、3 回までの数にかかわらず送る。
/// 送る時を過ぎた・材料が足りないときは送らず、理由を返す。送った結果は記録に残る
pub(super) async fn resend(
    gate: &Gate,
    us: &Us,
    survey: Option<&str>,
    cal: &BusinessCalendar,
    deal_id: &str,
    name: &str,
    by: &str,
) -> Result<(), String> {
    let audit = gate.audit().map_err(|e| e.0)?;
    let s = (store::load(audit).await).map_err(|_| "練習の一覧を読めませんでした")?;
    if s.stopped {
        return Err("練習を止めています".into());
    }
    let deal = (s.deals.iter().find(|d| d.id == deal_id)).ok_or("練習の一覧に無い取引です")?;
    let (now, real) = (store::now_at(s.clock), store::now_at(None));
    let _one = ONE_BY_ONE.lock().await;
    let log = (store::mail_log(audit, deal_id, real.to_utc()).await)
        .map_err(|_| "実行の記録を読めませんでした")?;
    let hs = gate.hubspot().map_err(|e| e.0)?;
    let facts =
        (read(gate, hs, deal, log).await).map_err(|_| "HubSpot か記録を読めませんでした")?;
    let last = facts.mails(name).first().map(|r| r.state);
    if last != Some(FlowActionState::Failed) {
        return Err("「できなかった」文ではありません".into());
    }
    for item in facts.plan(us, survey, cal, now, real, true) {
        match item {
            Item::Ready(e, l) if e.name() == name => {
                // 門で断られた分も、記録の行になる
                return match mail::send(gate, deal_id, &e, *l, by).await {
                    Ok(r) if r.already => Err("もう送ったか、結果が分からないままの文です".into()),
                    Ok(_) => Ok(()),
                    Err(Stopped(why)) => Err(why),
                };
            }
            Item::Wait(n, why) if n == name => return Err(why),
            _ => {}
        }
    }
    Err("送る時を過ぎたか、日時が変わったか、別の文で済んでいます".into())
}

/// 起動する。練習のスイッチと `FLOW_PRACTICE_MAIL=auto` の両方がそろわなければ、何も読まない
pub fn spawn(state: Arc<crate::AppState>) {
    let env = PracticeEnv::from_env();
    if !env.on || std::env::var(SWITCH).ok().as_deref().map(str::trim) != Some("auto") {
        return;
    }
    let Some(us) = Us::from_env() else {
        tracing::warn!(
            "flow: 練習の文は送りません ({} か {} が空です)",
            letters::COMPANY,
            letters::DIVISION
        );
        return;
    };
    let gate = Gate::with_env(&state, env);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(TICK).await;
            let (gate, us) = (gate.clone(), us.clone());
            let run = tokio::spawn(async move {
                let survey = letters::survey_from_env();
                tick(&gate, &us, survey.as_deref(), &cs_assigned::calendar(&[])).await
            });
            match run.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(error = %e, "flow: 練習の文の周回に失敗しました"),
                Err(_) => tracing::error!("flow: 練習の文の周回が途中で止まりました"),
            }
        }
    });
}
