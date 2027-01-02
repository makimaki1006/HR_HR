//! 初回 MTG の後半。CS の責任者が担当の CS と日時を 1 度に選ぶと、枠の中の担当 → Zoom の会議 (90 分) →
//! CS 本人のカレンダー → 顧客へのメール 1 通 (担当の挨拶と初回 MTG の案内をまとめたもの)、が続けて動く。
//!
//! - 選ぶ口は [`choose`] だけで、続けて [`advance`] を呼ぶ。候補日を集めて CS を挙げる所 (前半) が呼ぶ。選んだ人と日時は、枠の記録の 1 行
//!   (`cs-人@日時#回`) に一緒に残し、そこから次の段を決める
//! - 選んだ後に、枠の中の担当か記録の日時 (`first_mtg_at`) が別の値になっていれば進まず、選び直してもらう
//!   (前の担当と新しい日時の組で、会議や案内を出さない)
//! - 段の進め方・止まり方・「分からない」の扱いは [`super::steps`]。案内は、最後に届いたものが今の日時・担当・会議と違うときだけ、もう 1 通出す ([`first_mtg_turn`])
//! - 契約種別が「継続契約」「再契約」「FS - 再契約」なら何も出さない。空は新しい契約とみなして画面にそう出し、知らない値は止めて理由を出す
//! - 過ぎた日時かは練習の日付で見る

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDateTime, Utc};

use super::create::{delivery_of, home_of};
use super::gate::{Act, Gate, Stopped};
use super::handover::Plan;
use super::letters::{self, survey_from_env, Customer, Me, Slot, Us};
use super::mail::{first_mtg_turn, Errand, Turn, FIRST_MTG};
use super::steps::{is_done, run_one, unsure, Step, Tail, Talk, FRAME, MAIL, MAX_STEPS};
use super::store::{self, LogRow};
use crate::audit::AuditDb;
use crate::flow::actions::{FlowActionState, BY_AUTO};
use crate::flow::detect::parse_hubspot_time;
use crate::flow::drafts::apo_handover::{read_owners, OwnerRow};
use crate::flow::drafts::split_meeting_id;
use crate::flow::records::{self, SaveError, Who, FIRST_MTG_AT, FIRST_MTG_DATE};
use crate::flow::rules::CONTRACT_TYPE;

/// 初回 MTG の長さ
pub(super) const MINUTES: u32 = 90;
/// 会議と予定の名前の頭
const BASE: &str = "初回";
/// 選んだ記録の名前の頭
const PICK: &str = "cs-";
/// 納品管理の取引へ写した記録の名前の頭 (選んだ記録とは分ける。会議と案内は元の取引だけが出す)
const CARRY: &str = "carry-";
const NEW_CONTRACT: [&str; 3] = ["新規契約", "CS - 新規契約深耕", "CS - 新規契約紹介"];
/// 定期 MTG だけを続ける契約の種別
const RENEWAL: [&str; 3] = ["継続契約", "再契約", "FS - 再契約"];
pub(super) const ASSUMED: &str = "契約種別が空なので、新しい契約とみなして進めます";
const AGAIN: &str =
    "選んだ後に、担当か初回 MTG の日時が変わっています。担当の CS と日時を選び直してください";

/// 契約種別 (空でない) が新しい契約のものでなければ、初回 MTG を出さない理由
pub(super) fn not_new(kind: &str) -> Option<String> {
    if NEW_CONTRACT.contains(&kind) {
        None
    } else if RENEWAL.contains(&kind) {
        Some(format!(
            "契約種別が「{kind}」なので、担当の決定も、初回 MTG の会議と案内も出しません（定期 MTG だけを続けます）"
        ))
    } else {
        Some(format!(
            "契約種別「{kind}」が新しい契約か分からないので、止めています。HubSpot の契約種別を確かめてください"
        ))
    }
}

/// 責任者が選んだ 1 組
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Pick {
    pub cs: String,
    pub at: NaiveDateTime,
}

impl Pick {
    fn of(r: &LogRow) -> Option<Self> {
        let rest = r.draft_id.strip_prefix(PICK)?;
        let (cs, at) = split_meeting_id(rest.split('#').next()?)?;
        Some(Self { cs: cs.into(), at })
    }

    fn at_text(&self) -> String {
        self.at.format("%Y-%m-%dT%H:%M").to_string()
    }
}

fn is_pick(r: &LogRow) -> bool {
    r.drafter == FRAME && r.draft_id.starts_with(PICK)
}

fn is_first_mail(r: &LogRow) -> bool {
    r.drafter == MAIL && r.draft_id.starts_with(FIRST_MTG)
}

/// この流れの動作か (同じ取引の、ほかの文や会議を取り違えない)
fn is_mine(r: &LogRow) -> bool {
    is_pick(r) || r.drafter != FRAME && r.draft_id.starts_with(BASE)
}

/// 実行の記録と、最後に選ばれた 1 組
pub(super) async fn rows_of(
    gate: &Gate,
    deal_id: &str,
    now: DateTime<Utc>,
) -> Result<(Vec<LogRow>, Option<Pick>), Stopped> {
    let audit = gate.open_for(deal_id).await?;
    let rows = (store::log_of(audit, deal_id, now).await)
        .map_err(|_| Stopped::from("実行の記録を読めませんでした"))?;
    let pick = (rows.iter())
        .find(|r| is_pick(r) && is_done(r))
        .and_then(Pick::of);
    Ok((rows, pick))
}

/// 取引の今 (枠の中の値を重ねたもの) と、HR_HR 側の日時の記録
struct Deal {
    props: BTreeMap<String, Option<String>>,
    owners: Vec<OwnerRow>,
    /// 記録の日時 (無ければ空)
    at: String,
    /// 納品管理の取引の、枠の中の担当と日時の記録 (無ければ None)
    mate: (Option<String>, Option<String>),
    /// 練習の日付での今
    now: NaiveDateTime,
}

impl Deal {
    async fn read(gate: &Gate, deal_id: &str) -> Result<Self, Stopped> {
        let (audit, hs) = (gate.audit()?, gate.hubspot()?);
        let state = (store::load(audit).await)
            .map_err(|_| Stopped::from("練習の一覧を読めませんでした"))?;
        let frame =
            (state.deals.iter().find(|d| d.id == deal_id)).ok_or("練習の一覧に無い取引です")?;
        let props = [
            "consultant",
            "company_name",
            "contract_start_date",
            CONTRACT_TYPE,
        ];
        let mut deal = (hs.get_object_fresh("deals", deal_id, &props).await)
            .map_err(|_| Stopped::from("HubSpot から取引を読めませんでした"))?;
        frame.overlay(&mut deal.properties);
        let (owners, _) = (read_owners(hs).await).map_err(|e| Stopped(e.0))?;
        let at = recorded_at(audit, deal_id).await?.unwrap_or_default();
        let mate = match delivery_of(&state, deal_id) {
            Some(m) => (
                m.values.get("consultant").cloned().flatten(),
                recorded_at(audit, &m.id).await?,
            ),
            None => (None, None),
        };
        Ok(Self {
            props: deal.properties,
            owners,
            at,
            mate,
            now: store::now_at(state.clock).naive_local(),
        })
    }

    fn prop(&self, k: &str) -> Option<&str> {
        let v = self.props.get(k)?.as_deref()?.trim();
        (!v.is_empty()).then_some(v)
    }

    fn has(&self, p: &Pick) -> bool {
        self.prop("consultant") == Some(p.cs.as_str()) && self.at == p.at_text()
    }

    /// 納品管理の取引だけが、別の担当か日時に変わっていないか (まだ写していないのは、食い違いではない)
    fn mate_has(&self, p: &Pick) -> bool {
        let (cs, at) = &self.mate;
        cs.as_ref().is_none_or(|v| *v == p.cs) && at.as_ref().is_none_or(|v| *v == p.at_text())
    }

    /// この人とこの日時で進めてよいか。よければ会議を持つ人
    fn host(&self, p: &Pick) -> Result<Me, String> {
        if let Some(why) = self.prop(CONTRACT_TYPE).and_then(not_new) {
            return Err(why);
        }
        if p.at <= self.now {
            return Err(
                "初回 MTG の日時が過ぎています。担当の CS と日時を選び直してください".into(),
            );
        }
        let start = self
            .prop("contract_start_date")
            .and_then(parse_hubspot_time);
        if let Some(start) = start.filter(|s| p.at.date() < s.date_naive()) {
            return Err(format!(
                "初回 MTG の日時が、契約開始日（{}）より前です。契約の開始の後の日時を選んでください",
                start.format("%Y/%m/%d")
            ));
        }
        let o = (self.owners.iter().find(|o| o.id == p.cs))
            .ok_or("選んだ CS が、HubSpot の有効な担当者に見つかりません")?;
        Ok(Me {
            name: o.name.clone(),
            email: (o.email.clone())
                .ok_or("選んだ CS のメールが HubSpot に無いため、会議を作れません")?,
        })
    }

    /// 件名は顧客にも見えるので、社内の取引名は使わない
    fn topic(&self) -> String {
        self.prop("company_name").map_or_else(
            || "初回お打ち合わせ".to_string(),
            |c| format!("初回お打ち合わせ（{c} 様）"),
        )
    }
}

/// 記録の日時 (取り消しは空。入れたことが無ければ None)
async fn recorded_at(audit: &AuditDb, deal_id: &str) -> Result<Option<String>, Stopped> {
    Ok((records::of_deal(audit, deal_id).await)
        .map_err(|_| Stopped::from("初回 MTG の日時の記録を読めませんでした"))?
        .into_iter()
        .find(|r| r.kind == FIRST_MTG_AT)
        .map(|r| r.value))
}

/// 担当と日時を決める取引の番号 ([`home_of`])
pub(super) async fn home(gate: &Gate, deal_id: &str) -> Result<String, Stopped> {
    let s = (store::load(gate.audit()?).await)
        .map_err(|_| Stopped::from("練習の一覧を読めませんでした"))?;
    Ok(home_of(&s, deal_id).to_string())
}

/// 選んだ担当と日時を、商談の取引から納品管理の取引へ写す。どちらが先にできていてもよく、何度呼んでも同じ。
/// 写すのは枠の中の担当と日時の記録だけで、会議・予定・案内は元の取引だけが出す
pub(super) async fn carry(gate: &Gate, deal_id: &str, who: &Who) -> Result<(), Stopped> {
    let s = (store::load(gate.audit()?).await)
        .map_err(|_| Stopped::from("練習の一覧を読めませんでした"))?;
    let home = home_of(&s, deal_id);
    let Some(mate) = delivery_of(&s, home) else {
        return Ok(());
    };
    let now = Utc::now();
    let (_, Some(pick)) = rows_of(gate, home, now).await? else {
        return Ok(());
    };
    // 元の取引で食い違っている間は写さない (選び直したときに写る)
    if !Deal::read(gate, home).await?.has(&pick) {
        return Ok(());
    }
    if mate.values.get("consultant").cloned().flatten().as_ref() != Some(&pick.cs) {
        let (rows, _) = rows_of(gate, &mate.id, now).await?;
        let n = (rows.iter())
            .filter(|r| r.drafter == FRAME && r.draft_id.starts_with(CARRY) && is_done(r))
            .count();
        let name = format!("{CARRY}{}@{}#{n}", pick.cs, pick.at_text());
        let act = Act::Frame {
            applicant: None,
            stage: None,
            values: [("consultant".to_string(), Some(pick.cs.clone()))].into(),
        };
        let r = gate.run(&mate.id, &name, act, &who.email).await?;
        if r.action.state != FlowActionState::Done {
            return Err(Stopped(r.action.result));
        }
    }
    save_at(gate, &mate.id, &pick, who).await
}

async fn plan(gate: &Gate, deal_id: &str) -> Result<Plan, Stopped> {
    let now = Utc::now();
    let (rows, pick) = rows_of(gate, deal_id, now).await?;
    let Some(pick) = pick else {
        return Ok(Plan {
            needs_pick: true,
            message: unsure(&rows, is_mine)
                .unwrap_or("担当の CS と日時が選ばれると動きます")
                .into(),
            ..Default::default()
        });
    };
    let hs = gate.hubspot()?;
    let deal = Deal::read(gate, deal_id).await?;
    let picked = rows.iter().find(|r| is_pick(r) && is_done(r));
    let fs =
        (deal.owners.iter().find(|o| o.id == pick.cs)).map_or_else(String::new, |o| o.name.clone());
    // 案内は、最後に届いたものが今の日時・担当・会議と違うときだけ、もう 1 通出す
    let name = format!("{BASE}{}@{}", pick.cs, pick.at_text());
    let url = Tail::read(&rows, BASE, Some(name.clone()), None).url();
    let turn = match url.as_str() {
        "" => Turn::Unsure,
        url => first_mtg_turn(&rows, pick.at, &fs, url),
    };
    let mail = match &turn {
        Turn::Send(e, _) => Some(e.name()),
        Turn::Same => (rows.iter())
            .find(|r| is_first_mail(r) && r.state != FlowActionState::Failed)
            .map(|r| r.draft_id.clone()),
        Turn::Unsure => None,
    };
    let tail = Tail::read(&rows, BASE, Some(name), mail.as_deref());
    let mut p = Plan {
        when: pick.at.format("%Y/%m/%d %H:%M").to_string(),
        day: Some(pick.at.date()),
        fs,
        steps: vec![Step::of("担当の CS と日時を決める", picked)],
        notes: tail.notes(),
        changed_at: picked.and_then(|r| parse_hubspot_time(&r.started_at)),
        ..Default::default()
    };
    p.steps.extend(tail.steps([
        "CS の Zoom で会議を作る",
        "CS のカレンダーに予定を入れる",
        "顧客に、担当の挨拶と初回 MTG の案内を 1 通送る",
    ]));
    if deal.prop(CONTRACT_TYPE).is_none() {
        p.notes.push(ASSUMED.into());
    }
    if let Some(why) = unsure(&rows, is_mine) {
        p.message = why.into();
    } else if !(deal.has(&pick) && deal.mate_has(&pick)) {
        p.message = AGAIN.into();
    } else if tail.finished() {
        p.message = "案内まで送りました".into();
    } else {
        match deal.host(&pick) {
            Err(why) => p.message = why,
            Ok(host) => {
                let talk = Talk {
                    host,
                    topic: deal.topic(),
                    at: pick.at,
                    minutes: MINUTES,
                };
                let (errand, change) = match turn {
                    Turn::Send(e, c) => (e, c),
                    // 会議ができるまでは、案内の番が来ない (`next` が会議を返す)
                    _ => (Errand::FirstMtg(pick.at, 0), None),
                };
                let letter = move |us: &Us, me: &Me, to: &Customer, slot: &Slot| {
                    letters::first_mtg(us, me, to, slot, change, survey_from_env().as_deref())
                };
                match (tail.next(gate, hs, deal_id, &errand, talk, letter)).await? {
                    Ok(next) => p.next = Some(next),
                    Err(why) => p.message = why,
                }
            }
        }
    }
    Ok(p)
}

/// 日時と予定日の記録を、選んだ日時にそろえる
async fn save_at(gate: &Gate, deal_id: &str, pick: &Pick, who: &Who) -> Result<(), Stopped> {
    let audit = gate.audit()?;
    for (kind, value) in [
        (FIRST_MTG_AT, pick.at_text()),
        (FIRST_MTG_DATE, pick.at.format("%Y-%m-%d").to_string()),
    ] {
        let save = || records::save(audit, deal_id, kind, "", &value, None, who);
        let r = match save().await {
            // 同時に押された。もう同じ値なら、次は何も書かずに済む
            Err(SaveError::Conflict) => save().await,
            r => r,
        };
        if r.is_err() {
            return Err(
                "担当は決まりましたが、初回 MTG の日時の記録を残せませんでした。同じ担当と日時で、もう一度選んでください"
                    .into(),
            );
        }
    }
    Ok(())
}

/// 担当の CS と日時を 1 度に決める (会議からは [`advance`] で続ける)。`Err` は決めなかった理由。
/// 同じ組をもう一度選んでも増えない。別の組を選ぶと、新しい会議・予定・案内が出る
pub(super) async fn choose(
    gate: &Gate,
    deal_id: &str,
    cs_id: &str,
    at: &str,
    who: &Who,
) -> Result<(), Stopped> {
    let now = Utc::now();
    let deal_id = home(gate, deal_id).await?;
    let deal_id = deal_id.as_str();
    let at = records::date_time(at.trim()).ok_or("初回 MTG の日時を読めません")?;
    let want = Pick {
        cs: cs_id.trim().into(),
        at,
    };
    let (rows, before) = rows_of(gate, deal_id, now).await?;
    if let Some(why) = unsure(&rows, is_mine) {
        return Err(why.into());
    }
    let deal = Deal::read(gate, deal_id).await?;
    let host = deal.host(&want).map_err(Stopped)?;
    if !(gate.env().owners.as_ref()).is_some_and(|o| o.contains(&want.cs)) {
        return Err("練習では選べない担当です".into());
    }
    // 会議で断られると、担当だけが決まって止まる。先に門に聞く
    let meeting = Act::Meeting {
        host: host.email,
        guests: vec![],
        topic: deal.topic(),
        starts_at: want.at_text(),
        minutes: MINUTES,
    };
    gate.permits(deal_id, &meeting).await?;
    if before.as_ref() != Some(&want) || deal.prop("consultant") != Some(want.cs.as_str()) {
        let n = rows.iter().filter(|r| is_pick(r) && is_done(r)).count();
        let name = format!("{PICK}{}@{}#{n}", want.cs, want.at_text());
        let act = Act::Frame {
            applicant: None,
            stage: None,
            values: [("consultant".to_string(), Some(want.cs.clone()))].into(),
        };
        let r = gate.run(deal_id, &name, act, &who.email).await?;
        if r.action.state != FlowActionState::Done {
            return Err(Stopped(r.action.result));
        }
    }
    save_at(gate, deal_id, &want, who).await?;
    carry(gate, deal_id, who).await
}

/// 動かせる所まで続けて動かす。`Err` は、動かす前に止まった理由
pub(super) async fn advance(gate: &Gate, deal_id: &str, by: &str) -> Result<(), Stopped> {
    let deal_id = home(gate, deal_id).await?;
    let deal_id = deal_id.as_str();
    for _ in 0..MAX_STEPS {
        let p = plan(gate, deal_id).await?;
        let Some(next) = p.next else { break };
        if !run_one(gate, deal_id, next, p.changed_at, by).await? {
            break;
        }
    }
    Ok(())
}

/// 画面に出す今の状態
pub(super) async fn view(gate: &Gate, deal_id: &str) -> Result<Plan, Stopped> {
    if home(gate, deal_id).await? != deal_id {
        return Ok(Plan {
            message: "担当の CS と日時は、元の商談の取引で決めます".into(),
            ..Default::default()
        });
    }
    plan(gate, deal_id).await
}

/// 見張り役の周回の後。再起動などで途中になった分を続ける
pub(super) async fn resume_all(gate: &Gate) {
    let Ok(audit) = gate.audit() else { return };
    let Ok(s) = store::load(audit).await else {
        return;
    };
    let picked = |d: &&store::PracticeDeal| {
        !s.stopped && d.values.contains_key("consultant") && home_of(&s, &d.id) == d.id
    };
    // 枠の中で担当を決めた取引だけ (納品管理の取引は、元の取引で続ける)
    for d in s.deals.iter().filter(picked) {
        // 写す前に止まっていた分だけ写す。写した後に人が変えた値は戻さない
        if let Some(m) = delivery_of(&s, &d.id) {
            let none = m.values.get("consultant").cloned().flatten().is_none();
            if none && matches!(recorded_at(audit, &m.id).await, Ok(None)) {
                let who = Who {
                    email: BY_AUTO.into(),
                    account_id: BY_AUTO.into(),
                    session_id: String::new(),
                };
                if let Err(Stopped(why)) = carry(gate, &d.id, &who).await {
                    tracing::info!(
                        why,
                        "flow: 練習の納品管理の取引へ、担当と日時を写せませんでした"
                    );
                }
            }
        }
        if let Err(Stopped(why)) = advance(gate, &d.id, BY_AUTO).await {
            tracing::info!(why, "flow: 練習の初回 MTG を自動で続けられませんでした");
        }
    }
}
