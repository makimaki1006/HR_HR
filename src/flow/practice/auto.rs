//! 練習の取引だけで、決まった時が来た文を自動で送る (`FLOW_PRACTICE_MAIL=auto`。既定は切)。
//!
//! 2 分おきに練習の一覧の取引を読み、送る時が来ていて、まだ送っていない文を [`mail::send`] (門) で送る。
//!
//! | 文 | いつ | だれから |
//! |---|---|---|
//! | 前日の知らせ | 商談の前の営業日の 9 時 | 取引の担当 |
//! | 担当の挨拶と初回 MTG の案内 (1 通) | 担当・日時の記録・その日時の Zoom の会議がそろったらすぐ。続きの契約には送らない | コンサル担当 |
//! | 応募の受付 | 取引の求人に応募が入ったらすぐ。夜も休みも (仮) | コンサル担当 (仮) |
//!
//! - 商談の案内は、ここでは送らない (アポの引き渡しが、会議を作った後に [`mail::send`] を呼ぶ)
//! - 前日の知らせは、案内を送った商談だけ。案内が日時の確認を兼ねていれば送らない
//! - 送る時は練習の日付で見る ([`store::now_at`])。記録の時刻と、やり直しの間は実際の時計
//! - 材料が 1 つでも欠ける・読めないときは送らない。推測で埋めない
//! - 「できなかった」(確かに送っていない) は、10 分あけて 3 回まで。「分からない」は送り直さない

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDateTime, NaiveTime, Timelike};
use serde_json::Value;

use super::config::PracticeEnv;
use super::gate::{Gate, Stopped};
use super::letters::{self, Customer, Me, Slot, Us};
use super::mail::{self, Errand, Letter, FIRST_MTG};
use super::store::{self, LogRow, PracticeDeal};
use crate::flow::actions::{FlowActionState, BY_AUTO};
use crate::flow::detect::{jst, parse_hubspot_time, BusinessCalendar};
use crate::flow::drafts::{cs_assigned, split_meeting_id};
use crate::flow::records::{self, FIRST_MTG_AT};
use crate::flow::rules::CONTRACT_TYPE;
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const SWITCH: &str = "FLOW_PRACTICE_MAIL";
const TICK: Duration = Duration::from_secs(120);
/// 新しい契約の種別。空も新しい契約とみなす。ほか (継続契約・再契約・知らない値) には初回 MTG の案内を送らない
const NEW_CONTRACT: [&str; 3] = ["新規契約", "CS - 新規契約深耕", "CS - 新規契約紹介"];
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

/// 新しい契約か。契約種別の欄だけで見る
pub(super) fn is_new(contract_type: Option<&str>) -> bool {
    contract_type.is_none_or(|t| NEW_CONTRACT.contains(&t))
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
    /// 取引の担当 (商談に出る人)
    pub sales: Option<Me>,
    /// コンサル担当
    pub cs: Option<Me>,
    pub meeting_at: Option<NaiveDateTime>,
    /// 続きの契約でない
    pub new_contract: bool,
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

    /// まだ送っていない (「できなかった」は間をあけて 3 回まで)。`real` は実際の今
    fn open(&self, errand: &Errand, real: DateTime<FixedOffset>) -> bool {
        let name = errand.name();
        let past: Vec<_> = (self.rows("practice_mail"))
            .filter(|r| r.draft_id == name)
            .collect();
        past.len() < MAX_TRIES
            && past.iter().all(|r| {
                r.state == FlowActionState::Failed
                    && started(r).is_some_and(|t| (real - t).num_minutes() >= RETRY_MINUTES)
            })
    }

    /// 送る時が来ている文。`now` は練習の時計、`real` は実際の時計
    pub fn due(
        &self,
        us: &Us,
        survey: Option<&str>,
        cal: &BusinessCalendar,
        now: DateTime<FixedOffset>,
        real: DateTime<FixedOffset>,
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
            let early = invited.is_some_and(|r| !r.summary.contains(letters::CHANGE));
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
            let at = self.first_at.filter(|t| *t > naive && self.new_contract);
            if let Some(at) = at {
                let url = (self.rows("practice_meeting").filter(done))
                    .find(|r| split_meeting_id(&r.draft_id).is_some_and(|(_, t)| t == at))
                    .map(|r| r.made.clone())
                    .filter(|u| u.starts_with("https://"));
                if let Some(url) = url {
                    let slot = Slot {
                        at,
                        minutes: FIRST_MINUTES,
                        url,
                    };
                    let errand = Errand::FirstMtg(at);
                    // 前に別の日時で届いた (かもしれない) なら、日時変更の文にする
                    let again = (self.rows("practice_mail")).any(|r| {
                        r.state != FlowActionState::Failed
                            && r.draft_id.starts_with(FIRST_MTG)
                            && r.draft_id != errand.name()
                    });
                    out.push((errand, letters::first_mtg(us, me, to, &slot, again, survey)));
                }
            }
            for a in &self.applicants {
                out.push((
                    Errand::Applied(a.id.clone()),
                    letters::applied(us, me, &a.name, &a.email, &to.company, &a.job),
                ));
            }
        }
        out.retain(|(e, _)| self.open(e, real));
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

/// 材料を読む。読めなければ `Err` (次の回でやり直す)
async fn read(
    gate: &Gate,
    hs: &HubSpotClient,
    deal: &PracticeDeal,
    log: Vec<LogRow>,
) -> Result<Facts, String> {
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
    let mut people = contacts.iter().filter_map(|c| {
        let email = prop(&c.properties, "email").filter(|a| allowed(a))?;
        let name = ["lastname", "firstname"].map(|k| prop(&c.properties, k));
        Some((
            name.into_iter().flatten().collect::<Vec<_>>().join(" "),
            email,
        ))
    });
    let one = people.next().filter(|_| people.next().is_none());
    let customer = company.zip(one).map(|(company, (person, email))| Customer {
        company,
        person,
        email,
    });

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
        new_contract: is_new(get(CONTRACT_TYPE).as_deref()),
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
    let log = store::log(audit, real.to_utc()).await?;
    for deal in &s.deals {
        let mine = log.iter().filter(|r| r.deal_id == deal.id).cloned();
        let facts = match read(gate, &hs, deal, mine.collect()).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "flow: 練習の文の材料を読めませんでした");
                continue;
            }
        };
        for (errand, letter) in facts.due(us, survey, cal, now, real) {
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
