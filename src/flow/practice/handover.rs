//! アポの引き渡し (A08)。SV が FS を選ぶと、担当替え → Zoom の会議 → FS 本人のカレンダー → 顧客への案内のメール 1 通、
//! が続けて動く。顧客のカレンダーには招待しない。
//!
//! - 1 段ごとに、枠の値・HubSpot の今の担当・実行の記録を読み直して「次の段」を決め、門を通して 1 つだけ動かす。
//!   「できた」でなければそこで止まる。次に呼ばれたときは、止まった段から続く (進み具合の表は持たない)
//! - FS を選ぶのは BPO のアポだけ。担当がもう FS のチームの人なら選ばない。自分で取ったアポは会議から始まる
//! - 会議の名前には FS と商談の日時を入れる。どちらかが変われば新しい会議と予定を作り、前の分は残して知らせる
//! - 案内は商談の日時ごとに 1 通。商談の前の営業日より後に送るときは、日時の確認を兼ねる文にする
//! - 「分からない」が 1 つでもあれば進まない。オーナーが相手の画面で確かめて結果を入れる
//! - 自動で続けるのは、枠の値が変わった後と見張り役の周回の後。**「できなかった」は自動でやり直さない**

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};

use super::auto::customer;
use super::config::PracticeEnv;
use super::gate::{Act, Change, Gate, Stopped};
use super::letters::{self, Me, Slot};
use super::mail::{Errand, INVITE};
use super::store::{self, LogRow};
use crate::flow::actions::{FlowActionState, BY_AUTO};
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::drafts::apo_handover::{
    fs_excluded, meeting_time, meetings_on, read_owners, OwnerRow, FS_TEAM, ZOOM_MINUTES,
};
use crate::flow::drafts::{cs_assigned, meeting_id, setting_of, split_meeting_id};
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::types::RecordType;

/// BPO のアポ日確定
const BPO_APO: &str = "1095457875";
/// アポ日確定 (BPO・新規営業・リクロジエージェント)
const APO_STAGES: [&str; 3] = [BPO_APO, "52035886", "4766327533"];
/// 枠の値が変わってから、自動で続けるまで待つ秒数 (仮)。日と時刻を別々に直したときに、途中の値で会議を作らない
const SETTLE_SECS: i64 = 60;
/// 1 回に動かす段の上限 (取り違えで回り続けないための止め)
const MAX_STEPS: usize = 6;

const WRITE: &str = "practice_hubspot_write";
const MEETING: &str = "practice_meeting";
const EVENT: &str = "practice_event";
const MAIL: &str = "practice_mail";
const FRAME: &str = "practice_frame";

/// 段 1 つの今
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Step {
    pub label: &'static str,
    /// まだ動かしていなければ None
    pub state: Option<FlowActionState>,
    pub text: String,
    pub url: String,
}

/// 次に動かすもの
#[derive(Debug, Clone, PartialEq, Eq)]
struct Next {
    name: String,
    act: Act,
    /// 前に「できなかった」(自動では動かさない)
    failed: bool,
}

/// 取引 1 件の引き渡しの今
#[derive(Debug, Clone, Default)]
pub(super) struct Plan {
    /// 商談の日時 (画面に出す文)
    pub when: String,
    pub day: Option<NaiveDate>,
    /// いまの担当の名前
    pub fs: String,
    pub bpo: bool,
    /// FS を選ぶのを待っている
    pub needs_pick: bool,
    pub steps: Vec<Step>,
    pub notes: Vec<String>,
    /// 止まっている理由・次にすること
    pub message: String,
    pub owners: Vec<OwnerRow>,
    pub team: String,
    next: Option<Next>,
    /// 枠の値が最後に変わった時刻
    changed_at: Option<DateTime<FixedOffset>>,
}

impl Plan {
    pub fn can_run(&self) -> bool {
        self.next.is_some()
    }
}

/// 会議の URL (記録に残せなかったときは、結果の文から拾う)
fn url_of(r: &LogRow) -> String {
    if r.made.starts_with("https://") {
        return r.made.clone();
    }
    let rest = r.result.find("https://").map_or("", |i| &r.result[i..]);
    rest.trim_end_matches('）').to_string()
}

fn open(s: FlowActionState) -> bool {
    matches!(s, FlowActionState::Unknown | FlowActionState::Reserved)
}

/// 今の状態を読み、次の段を決める。`pick` は選んだ FS の担当者の番号
async fn plan(
    gate: &Gate,
    deal_id: &str,
    pick: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Plan, Stopped> {
    let audit = gate.open_for(deal_id).await?;
    let state =
        (store::load(audit).await).map_err(|_| Stopped::from("練習の一覧を読めませんでした"))?;
    let frame = (state.deals.iter().find(|d| d.id == deal_id)).ok_or("練習の一覧に無い取引です")?;
    let entered_key = |s: &str| format!("hs_v2_date_entered_{s}");
    let entered_keys = APO_STAGES.map(entered_key);
    let mut props = vec![
        "dealstage",
        "hubspot_owner_id",
        "company_name",
        "scheduled_business_meeting_date",
        "bpo_23",
        "jikan",
    ];
    props.extend(entered_keys.iter().map(String::as_str));
    let hs = gate.hubspot()?;
    let mut deal = (hs.get_object_fresh("deals", deal_id, &props).await)
        .map_err(|_| Stopped::from("HubSpot から取引を読めませんでした"))?;
    // 担当だけは HubSpot の値を使う (本当に書く項目なので、枠の中の値では決めない)
    let owner_now = deal.properties.get("hubspot_owner_id").cloned().flatten();
    frame.overlay(&mut deal.properties);
    let prop = |k: &str| {
        let v = deal.properties.get(k).cloned().flatten()?;
        Some(v.trim().to_string()).filter(|s| !s.is_empty())
    };
    let stage = prop("dealstage").unwrap_or_default();
    if !APO_STAGES.contains(&stage.as_str()) {
        return Ok(Plan {
            message: "アポ日確定にいる間だけ動きます".into(),
            ..Default::default()
        });
    }
    let entered = prop(&entered_key(&stage)).and_then(|s| parse_hubspot_time(&s));
    let rows = (store::log_of(audit, deal_id, now).await)
        .map_err(|_| Stopped::from("実行の記録を読めませんでした"))?;
    let at = |r: &LogRow| parse_hubspot_time(&r.started_at);
    let (owners, _) = (read_owners(hs).await).map_err(|e| Stopped(e.0))?;
    let setting = setting_of(audit, &FS_TEAM).await;
    let team = setting.as_str().unwrap_or("新規営業").trim().to_string();
    let bpo = stage == BPO_APO;
    let person = |id: &str| owners.iter().find(|o| o.id == id);

    // ── 担当替え ──
    let picks: Vec<&LogRow> = (rows.iter())
        .filter(|r| r.drafter == WRITE && r.draft_id.starts_with("fs-"))
        .collect();
    let id_in = |r: &LogRow| {
        let rest = r.draft_id.trim_start_matches("fs-");
        rest.split('#').next().unwrap_or("").to_string()
    };
    // このアポに入った後に選んだ分だけ (前のアポで選んだ人を引き継がない)
    let chosen = (picks.iter())
        .filter(|r| r.state == FlowActionState::Done && (entered.is_none() || at(r) >= entered))
        .map(|r| id_in(r))
        .next();
    let owner = owner_now.as_deref().map(str::trim).unwrap_or("");
    let is_fs = person(owner).is_some_and(|o| o.teams.contains(&team));
    let needs_pick = bpo && !is_fs && (chosen.as_deref() != Some(owner) || owner.is_empty());
    let (day, minutes, start) = meeting_time(prop);
    let mut p = Plan {
        when: start.map_or_else(String::new, |t| t.format("%Y/%m/%d %H:%M").to_string()),
        day,
        fs: person(owner).map_or_else(String::new, |o| o.name.clone()),
        bpo,
        needs_pick,
        changed_at: rows.iter().find(|r| r.drafter == FRAME).and_then(at),
        ..Default::default()
    };
    if start.is_none() {
        p.message = match (day, minutes) {
            (None, _) => "取引に商談の日がありません。入れると続きが動きます".into(),
            _ => "取引に商談の時刻が無いか、読めません。入れると続きが動きます".into(),
        };
    } else if start.is_some_and(|t| t <= now) {
        p.message = "商談の日時が過ぎています。日時を直すと続きが動きます".into();
    }
    if bpo && (needs_pick || !picks.is_empty()) {
        let last = picks
            .first()
            .filter(|r| needs_pick || Some(id_in(r)) == chosen);
        p.steps.push(Step {
            label: "取引の担当を FS に替える",
            state: last.map(|r| r.state),
            text: last.map(|r| r.result.clone()).unwrap_or_default(),
            url: String::new(),
        });
    }

    // ── Zoom の会議 ──
    let done = |r: &LogRow| r.state == FlowActionState::Done;
    let of =
        |kind: &str, name: &str| (rows.iter()).find(|r| r.drafter == kind && r.draft_id == name);
    let step = |label: &'static str, r: Option<&LogRow>| Step {
        label,
        state: r.map(|r| r.state),
        text: r.map(|r| r.result.clone()).unwrap_or_default(),
        url: String::new(),
    };
    let meetings: Vec<&LogRow> = rows.iter().filter(|r| r.drafter == MEETING).collect();
    let name = start
        .filter(|_| !needs_pick)
        .map(|t| meeting_id(&format!("fs{owner}"), t));
    let this = name.as_deref().and_then(|n| of(MEETING, n));
    p.steps.push(Step {
        label: "FS の Zoom で会議を作る",
        state: this.map(|r| r.state),
        text: this.map(|r| r.result.clone()).unwrap_or_default(),
        url: this
            .filter(|r| r.state == FlowActionState::Done)
            .map(|r| url_of(r))
            .unwrap_or_default(),
    });
    for r in &meetings {
        if r.state != FlowActionState::Done || Some(r.draft_id.as_str()) == name.as_deref() {
            continue;
        }
        let when = split_meeting_id(&r.draft_id).map_or_else(String::new, |(_, t)| {
            t.format("%Y/%m/%d %H:%M ").to_string()
        });
        let event = of(EVENT, &r.draft_id).is_some_and(done);
        p.notes.push(format!(
            "前の会議{}が残っています（{when}{}）。要らなければ、人が消してください",
            if event {
                "と、カレンダーの予定"
            } else {
                ""
            },
            url_of(r)
        ));
    }

    // ── FS のカレンダーと、案内のメール ──
    let event = name.as_deref().and_then(|n| of(EVENT, n));
    p.steps.push(step("FS のカレンダーに予定を入れる", event));
    let errand = start.map(|t| Errand::Invite(t.with_timezone(&jst()).naive_local()));
    let invite = errand.as_ref().and_then(|e| of(MAIL, &e.name()));
    p.steps.push(step("顧客に案内のメールを 1 通送る", invite));
    let url = this
        .filter(|r| done(r))
        .map(|r| url_of(r))
        .unwrap_or_default();
    if invite.is_some_and(|r| done(r) && !url.is_empty() && !r.summary.contains(&url)) {
        p.notes.push(
            "送った案内の URL は、前の会議のものです。同じ日時の案内は 2 通送らないので、新しい URL は人が知らせてください"
                .into(),
        );
    }

    // ── 次の段 ──
    let unsure = (rows.iter())
        .filter(|r| r.drafter != FRAME && (r.drafter != MAIL || r.draft_id.starts_with(INVITE)))
        .find(|r| open(r.state));
    if let Some(r) = unsure {
        p.message = match r.state {
            FlowActionState::Reserved => "いま動いています。少し待って開き直してください".into(),
            _ => {
                "できたかどうか分からない動作があります。下の「実行の記録」で結果を入れると続きます"
                    .into()
            }
        };
    } else if let Some(to) = pick.filter(|to| bpo && (needs_pick || *to != owner)) {
        let Some(o) = person(to) else {
            return Err("選んだ担当が、HubSpot の有効な担当者に見つかりません".into());
        };
        let n = picks.iter().filter(|r| r.state == FlowActionState::Done);
        let name = format!("fs-{to}#{}", n.count());
        // 日時が決まっていなければ、担当だけ替えて止まることが無いように、選ぶ前に直してもらう
        if p.message.is_empty() {
            p.next = Some(Next {
                failed: picks.iter().any(|r| r.draft_id == name),
                name,
                act: Act::HubSpotWrite(vec![Change {
                    property: "hubspot_owner_id".into(),
                    label: "取引の担当".into(),
                    to: to.into(),
                    to_text: o.name.clone(),
                }]),
            });
        }
    } else if needs_pick {
        if p.message.is_empty() {
            p.message = "商談に出る FS を選んでください".into();
        }
    } else if [this, event, invite].iter().all(|r| r.is_some_and(done)) {
        p.message = "案内まで送りました".into();
    } else if p.message.is_empty() {
        let (Some(o), Some(at), Some(name)) = (person(owner), start, name) else {
            p.message = "取引の担当が空か、いまの担当者に見つかりません".into();
            (p.owners, p.team) = (owners, team);
            return Ok(p);
        };
        let Some(host) = &o.email else {
            p.message = "担当のメールが HubSpot に無いため、会議を作れません".into();
            (p.owners, p.team) = (owners, team);
            return Ok(p);
        };
        let failed = |r: Option<&LogRow>| r.is_some_and(|r| r.state == FlowActionState::Failed);
        let at = at.with_timezone(&jst()).naive_local();
        let starts_at = at.format("%Y-%m-%dT%H:%M").to_string();
        let minutes = (setting_of(audit, &ZOOM_MINUTES).await.as_u64())
            .filter(|m| (1..=24 * 60).contains(m))
            .unwrap_or(60) as u32;
        // 件名は顧客にも見えるので、社内の取引名は使わない
        let topic = prop("company_name").map_or_else(
            || "お打ち合わせ".to_string(),
            |c| format!("お打ち合わせ（{c} 様）"),
        );
        p.next = if !this.is_some_and(done) {
            Some(Next {
                name,
                failed: failed(this),
                act: Act::Meeting {
                    host: host.clone(),
                    guests: vec![],
                    topic,
                    starts_at,
                    minutes,
                },
            })
        } else if !event.is_some_and(done) {
            let record = record_url(&hubspot_portal_id(), RecordType::Deal, deal_id);
            Some(Next {
                name,
                failed: failed(event),
                act: Act::Event {
                    host: host.clone(),
                    guests: vec![],
                    title: topic,
                    starts_at,
                    minutes,
                    body: format!("Zoom: {url}\n取引: {record}"),
                },
            })
        } else {
            // 案内。材料が 1 つでも欠ければ送らない
            let (_, assoc) = hs
                .get_object_with_associations(
                    "deals",
                    deal_id,
                    &["dealname"],
                    &["contacts", "companies"],
                )
                .await
                .map_err(|_| Stopped::from("HubSpot から取引の担当者を読めませんでした"))?;
            let to = (customer(gate, hs, &assoc).await).map_err(Stopped)?;
            match (gate.us(), to) {
                (Some(us), Some(to)) => {
                    let me = Me {
                        name: o.name.clone(),
                        email: host.clone(),
                    };
                    let slot = Slot { at, minutes, url };
                    let today = now.with_timezone(&jst()).date_naive();
                    let called_today = entered.is_some_and(|t| t.date_naive() == today);
                    let confirm = today >= cs_assigned::calendar(&[]).sub(at.date(), 1);
                    let l = letters::invite(&us, &me, &to, &slot, called_today, confirm, None);
                    Some(Next {
                        name: Errand::Invite(at).name(),
                        failed: failed(invite),
                        act: l.act()?,
                    })
                }
                (None, _) => {
                    p.message = format!(
                        "当社の名前と事業部の設定（{}・{}）が無いため、案内を送れません",
                        letters::COMPANY,
                        letters::DIVISION
                    );
                    None
                }
                _ => {
                    p.message = "会社か、送ってよいアドレスの担当者（コンタクト）が 1 人に決まらないため、案内を送れません"
                        .into();
                    None
                }
            }
        };
    }
    (p.owners, p.team) = (owners, team);
    Ok(p)
}

/// 動かせる所まで続けて動かす。`Err` は、動かす前に止まった理由
pub(super) async fn advance(
    gate: &Gate,
    deal_id: &str,
    pick: Option<&str>,
    by: &str,
) -> Result<(), Stopped> {
    let auto = by == BY_AUTO;
    for _ in 0..MAX_STEPS {
        let now = Utc::now();
        let p = plan(gate, deal_id, pick, now).await?;
        let Some(next) = p.next else { break };
        let moving = (p.changed_at).is_some_and(|t| (now - t.to_utc()).num_seconds() < SETTLE_SECS);
        if auto && (next.failed || moving) {
            break;
        }
        let r = gate.run(deal_id, &next.name, next.act, by).await?;
        if r.action.state != FlowActionState::Done {
            break;
        }
    }
    Ok(())
}

/// 画面に出す今の状態
pub(super) async fn view(gate: &Gate, deal_id: &str) -> Result<Plan, Stopped> {
    plan(gate, deal_id, None, Utc::now()).await
}

/// 選べる FS 1 人
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Candidate {
    pub id: String,
    pub name: String,
    /// その日の商談の件数 (読めなければ None)
    pub meetings: Option<u32>,
    /// 練習で替えてよい担当か
    pub allowed: bool,
}

/// FS のチームの人と、練習で許した担当。許した人を先に並べる
pub(super) async fn candidates(gate: &Gate, p: &Plan) -> Vec<Candidate> {
    let allowed = |id: &str| (gate.env().owners.as_ref()).is_some_and(|o| o.contains(id));
    let mut list: Vec<Candidate> = (p.owners.iter())
        .filter(|o| allowed(&o.id) || (o.teams.contains(&p.team) && !fs_excluded(o)))
        .map(|o| Candidate {
            id: o.id.clone(),
            name: o.name.clone(),
            meetings: None,
            allowed: allowed(&o.id),
        })
        .collect();
    let ids: Vec<String> = list.iter().map(|c| c.id.clone()).collect();
    if let (Some(day), Ok(hs), false) = (p.day, gate.hubspot(), ids.is_empty()) {
        if let Ok((counts, _)) = meetings_on(hs, day, &ids).await {
            let counts: BTreeMap<String, u32> = counts;
            for c in &mut list {
                c.meetings = Some(counts.get(&c.id).copied().unwrap_or(0));
            }
        }
    }
    list.sort_by(|a, b| (!a.allowed, &a.name, &a.id).cmp(&(!b.allowed, &b.name, &b.id)));
    list
}

// ---------------------------------------------------------------------------
// 自動で続ける
// ---------------------------------------------------------------------------

async fn auto(gate: &Gate, deal_id: &str) {
    if let Err(Stopped(why)) = advance(gate, deal_id, None, BY_AUTO).await {
        tracing::info!(why, "flow: 練習の引き渡しを自動で続けられませんでした");
    }
}

/// 枠の値が変わった後。値が落ち着くのを待ってから続ける
pub(super) fn after_frame(state: &crate::AppState, env: &PracticeEnv, deal_id: &str) {
    let (gate, deal_id) = (Gate::with_env(state, env.clone()), deal_id.to_string());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(SETTLE_SECS as u64 + 5)).await;
        auto(&gate, &deal_id).await;
    });
}

/// 見張り役の周回の後。再起動などで途中になった分を続ける。スイッチが切なら何も読まない
pub fn kick(state: &Arc<crate::AppState>) {
    let env = PracticeEnv::from_env();
    if env.on {
        let gate = Gate::with_env(state, env);
        tokio::spawn(async move { resume_all(&gate).await });
    }
}

pub(super) async fn resume_all(gate: &Gate) {
    let Ok(audit) = gate.audit() else { return };
    let Ok(s) = store::load(audit).await else {
        return;
    };
    for d in s.deals {
        // 枠の中でアポ日確定に進めた取引だけ
        let stage = d.values.get("dealstage").and_then(Option::as_deref);
        if !s.stopped && stage.is_some_and(|s| APO_STAGES.contains(&s)) {
            auto(gate, &d.id).await;
        }
    }
}
