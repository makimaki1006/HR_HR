//! 練習の取引だけで、決まった時が来た文を自動で送る (`FLOW_PRACTICE_MAIL=auto`。既定は切)。
//!
//! 2 分おきに練習の一覧の取引を読み、送る時が来ていて、まだ送っていない文を [`mail::send`] (門) で送る。
//!
//! | 文 | いつ | だれから |
//! |---|---|---|
//! | 前日の知らせ | 商談の前の営業日の 9 時 | 取引の担当 |
//! | 担当決定の知らせ | 「運用MTG実施前」に入った翌営業日の 9 時。契約開始日が先ならその日 (仮) | コンサル担当 |
//! | 初回 MTG の案内 | 日時の記録と、その日時の Zoom の会議がそろったらすぐ | コンサル担当 |
//! | 応募の受付 | 取引の求人に応募が入ったらすぐ。夜も休みも (仮) | コンサル担当 (仮) |
//!
//! - 商談の案内は、ここでは送らない (アポの引き渡しが、会議を作った後に [`mail::send`] を呼ぶ)
//! - 前日の知らせは、案内を送った商談だけ。案内を前の営業日より後に送っていれば、案内が兼ねるので送らない
//! - 材料が 1 つでも欠ける・読めないときは送らない。推測で埋めない
//! - 「できなかった」(確かに送っていない) は、10 分あけて 3 回まで。「分からない」は送り直さない

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use serde_json::Value;

use super::config::PracticeEnv;
use super::gate::{Gate, Stopped};
use super::letters::{self, Customer, Me, Slot, Us};
use super::mail::{self, Errand, Letter};
use super::store::{self, LogRow, PracticeDeal};
use crate::flow::actions::{FlowActionState, BY_AUTO};
use crate::flow::detect::{jst, parse_hubspot_time, BusinessCalendar};
use crate::flow::drafts::{cs_assigned, split_meeting_id};
use crate::flow::records::{self, FIRST_MTG_AT};
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const SWITCH: &str = "FLOW_PRACTICE_MAIL";
const TICK: Duration = Duration::from_secs(120);
/// 運用MTG実施前
const BEFORE_MTG: &str = "52016153";
const BEFORE_MTG_AT: &str = "hs_v2_date_entered_52016153";
/// 朝の文を送る時間 (9 時から 19 時まで。前の営業日に送れなかった分も、この時間だけ)
const HOURS: std::ops::Range<u32> = 9..19;
const MINUTES: u32 = 60;
const MAX_TRIES: usize = 3;
const RETRY_MINUTES: i64 = 10;
const PROPERTIES: &[&str] = &[
    "dealstage",
    BEFORE_MTG_AT,
    "hubspot_owner_id",
    "consultant",
    "contract_start_date",
    "scheduled_business_meeting_date",
    "bpo_23",
    "jikan",
];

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
    /// 取引の担当 (商談に出る人)
    pub sales: Option<Me>,
    /// コンサル担当
    pub cs: Option<Me>,
    pub meeting_at: Option<NaiveDateTime>,
    /// 「運用MTG実施前」に今いるときの、入った時刻
    pub handed_at: Option<DateTime<FixedOffset>>,
    pub contract_start: Option<NaiveDate>,
    pub first_at: Option<NaiveDateTime>,
    pub applicants: Vec<Applicant>,
    /// この取引の実行の記録 (新しい順)
    pub log: Vec<LogRow>,
}

fn started(r: &LogRow) -> Option<DateTime<FixedOffset>> {
    parse_hubspot_time(&r.started_at).map(|t| t.with_timezone(&jst()))
}

impl Facts {
    fn rows(&self, kind: &'static str) -> impl Iterator<Item = &LogRow> {
        self.log.iter().filter(move |r| r.drafter == kind)
    }

    /// まだ送っていない (「できなかった」は間をあけて 3 回まで)
    fn open(&self, errand: &Errand, now: DateTime<FixedOffset>) -> bool {
        let name = errand.name();
        let past: Vec<_> = (self.rows("practice_mail"))
            .filter(|r| r.draft_id == name)
            .collect();
        past.len() < MAX_TRIES
            && past.iter().all(|r| {
                r.state == FlowActionState::Failed
                    && started(r).is_some_and(|t| (now - t).num_minutes() >= RETRY_MINUTES)
            })
    }

    /// 送る時が来ている文
    pub fn due(
        &self,
        us: &Us,
        cal: &BusinessCalendar,
        now: DateTime<FixedOffset>,
    ) -> Vec<(Errand, Letter)> {
        let mut out = Vec::new();
        let naive = now.naive_local();
        let today = now.date_naive();
        let office = HOURS.contains(&now.hour());
        let done = |r: &&LogRow| r.state == FlowActionState::Done;

        if let (Some(at), Some(me), Some(to)) = (self.meeting_at, &self.sales, &self.customer) {
            let day = cal.sub(at.date(), 1);
            // 日時が変わっていれば、新しい日時の案内が出るまで送らない
            let invited = (self.rows("practice_mail"))
                .filter(done)
                .find(|r| r.draft_id == Errand::Invite(at).name());
            let early = invited
                .and_then(started)
                .is_some_and(|t| t.date_naive() < day);
            let url = invited.and_then(|r| {
                let line = r.summary.lines().find_map(|l| l.strip_prefix("URL："))?;
                line.starts_with("https://").then(|| line.to_string())
            });
            if let (true, true, true, Some(url)) = (office && today >= day, naive < at, early, url)
            {
                let slot = Slot {
                    at,
                    minutes: MINUTES,
                    url,
                };
                out.push((
                    Errand::DayBefore(at),
                    letters::day_before(us, me, to, &slot),
                ));
            }
        }

        if let (Some(me), Some(to)) = (&self.cs, &self.customer) {
            let first_sent = (self.rows("practice_mail"))
                .any(|r| r.state != FlowActionState::Failed && r.draft_id.starts_with("初回MTG"));
            if let Some(entered) = self.handed_at {
                let next = cal.add(entered.date_naive(), 1);
                let day = self.contract_start.map_or(next, |s| next.min(s));
                if office && today >= day && !first_sent {
                    out.push((
                        Errand::Assigned,
                        letters::assigned(us, me, to, self.contract_start),
                    ));
                }
            }
            if let Some(at) = self.first_at.filter(|t| *t > naive) {
                let url = (self.rows("practice_meeting").filter(done))
                    .find(|r| split_meeting_id(&r.draft_id).is_some_and(|(_, t)| t == at))
                    .map(|r| r.made.clone())
                    .filter(|u| u.starts_with("https://"));
                if let Some(url) = url {
                    let slot = Slot {
                        at,
                        minutes: MINUTES,
                        url,
                    };
                    out.push((Errand::FirstMtg(at), letters::first_mtg(us, me, to, &slot)));
                }
            }
            for a in &self.applicants {
                out.push((
                    Errand::Applied(a.id.clone()),
                    letters::applied(us, me, &a.name, &a.email, &to.company, &a.job),
                ));
            }
        }
        out.retain(|(e, _)| self.open(e, now));
        out
    }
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

fn is_allowed(gate: &Gate, address: &str) -> bool {
    (gate.env().addresses.as_ref()).is_some_and(|s| s.contains(address))
}

type Linked = BTreeMap<String, (Vec<crate::hubspot::types::AssociationRef>, bool)>;

/// 顧客の宛名とアドレス。会社が読め、許したアドレスの担当者が 1 人に決まるときだけ
pub(super) async fn customer(
    gate: &Gate,
    hs: &HubSpotClient,
    assoc: &Linked,
) -> Result<Option<Customer>, String> {
    let e = |e: HubSpotError| e.to_string();
    let allowed = |a: &str| is_allowed(gate, a);
    let company = (cs_assigned::first_company(hs, assoc).await).map_err(|e| e.0)?;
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
    let mut people = contacts.iter().filter_map(|c| {
        let email = prop(&c.properties, "email").filter(|a| allowed(a))?;
        let name = ["lastname", "firstname"].map(|k| prop(&c.properties, k));
        Some((
            name.into_iter().flatten().collect::<Vec<_>>().join(" "),
            email,
        ))
    });
    let one = people.next().filter(|_| people.next().is_none());
    Ok(company.zip(one).map(|(company, (person, email))| Customer {
        company,
        person,
        email,
    }))
}

/// 材料を読む。読めなければ `Err` (次の回でやり直す)
async fn read(
    gate: &Gate,
    hs: &HubSpotClient,
    deal: &PracticeDeal,
    log: Vec<LogRow>,
) -> Result<Facts, String> {
    let e = |e: HubSpotError| e.to_string();
    let allowed = |a: &str| is_allowed(gate, a);
    let (mut r, assoc) = hs
        .get_object_with_associations("deals", &deal.id, PROPERTIES, &["contacts", "companies"])
        .await
        .map_err(e)?;
    deal.overlay(&mut r.properties);
    let get = |k: &str| prop(&r.properties, k);

    let customer = customer(gate, hs, &assoc).await?;
    let day = get("scheduled_business_meeting_date")
        .or_else(|| get("bpo_23"))
        .and_then(|s| parse_hubspot_time(&s))
        .map(|t| t.date_naive());
    let minutes = get("jikan").and_then(|s| crate::deal_note::link::parse_jikan(&s));
    let meeting_at =
        (day.zip(minutes)).map(|(d, m)| d.and_time(NaiveTime::MIN) + chrono::Duration::minutes(m));
    let audit = gate.audit().map_err(|e| e.0)?;
    let first_at = (records::of_deal(audit, &deal.id).await?.iter())
        .find(|v| v.kind == FIRST_MTG_AT)
        .and_then(|v| records::date_time(&v.value));
    Ok(Facts {
        customer,
        sales: person(hs, get("hubspot_owner_id")).await.map_err(e)?,
        cs: person(hs, get("consultant")).await.map_err(e)?,
        meeting_at,
        handed_at: (get("dealstage").as_deref() == Some(BEFORE_MTG))
            .then(|| get(BEFORE_MTG_AT).and_then(|s| parse_hubspot_time(&s)))
            .flatten()
            .map(|t| t.with_timezone(&jst())),
        contract_start: get("contract_start_date")
            .and_then(|s| parse_hubspot_time(&s))
            .map(|t| t.date_naive()),
        first_at,
        applicants: applicants(hs, deal, allowed).await.map_err(e)?,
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
                name: get("ouboshashimei")?,
                job: get("oubosaki_kyuujin_title")?,
                id: r.id,
            })
        })
        .collect())
}

/// 1 回分。送る時が来た文を送る
pub(super) async fn tick(
    gate: &Gate,
    us: &Us,
    cal: &BusinessCalendar,
    now: DateTime<FixedOffset>,
) -> Result<(), String> {
    let audit = gate.audit().map_err(|e| e.0)?;
    let hs = gate.hubspot().map_err(|e| e.0)?.background();
    let s = store::load(audit).await?;
    if s.stopped || s.deals.is_empty() {
        return Ok(());
    }
    let log = store::log(audit, now.to_utc()).await?;
    for deal in &s.deals {
        let mine = log.iter().filter(|r| r.deal_id == deal.id).cloned();
        let facts = match read(gate, &hs, deal, mine.collect()).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "flow: 練習の文の材料を読めませんでした");
                continue;
            }
        };
        for (errand, letter) in facts.due(us, cal, now) {
            if let Err(Stopped(why)) = mail::send(gate, &deal.id, &errand, letter, BY_AUTO).await {
                tracing::info!(why, "flow: 練習の文を送りませんでした");
            }
        }
    }
    Ok(())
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
                let now = chrono::Utc::now().with_timezone(&jst());
                tick(&gate, &us, &cs_assigned::calendar(&[]), now).await
            });
            match run.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(error = %e, "flow: 練習の文の周回に失敗しました"),
                Err(_) => tracing::error!("flow: 練習の文の周回が途中で止まりました"),
            }
        }
    });
}
