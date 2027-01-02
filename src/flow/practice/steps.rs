//! 続けて動かす段の共通の仕組み。「アポの引き渡し」([`super::handover`]) と「初回 MTG」([`super::first_mtg`]) が使う。
//!
//! - 後ろの 3 段 (Zoom の会議 → 持ち主のカレンダー → 顧客へのメール 1 通) の、今の状態と次の 1 つを、実行の記録から決める
//! - 「できた」でなければ止まり、次に呼ばれたときは止まった段から続く (進み具合の表は持たない)
//! - 「分からない」が 1 つでもあれば進まない。同じ中身のメールは 2 通送らず、自動では「できなかった」もやり直さない

use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};

use super::auto::customer;
use super::gate::{Act, Gate, Stopped};
use super::letters::{self, Customer, Me, Slot, Us};
use super::mail::{Errand, Letter};
use super::store::LogRow;
use crate::flow::actions::{FlowActionState, BY_AUTO};
use crate::flow::drafts::split_meeting_id;
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::types::RecordType;
use crate::hubspot::HubSpotClient;

/// 値が変わってから、自動で続けるまで待つ秒数 (仮)。日と時刻を別々に直したときに、途中の値で会議を作らない
pub(super) const SETTLE_SECS: i64 = 60;
/// 1 回に動かす段の上限 (取り違えで回り続けないための止め)
pub(super) const MAX_STEPS: usize = 6;

pub(super) const WRITE: &str = "practice_hubspot_write";
pub(super) const FRAME: &str = "practice_frame";
pub(super) const MEETING: &str = "practice_meeting";
pub(super) const EVENT: &str = "practice_event";
pub(super) const MAIL: &str = "practice_mail";

/// 段 1 つの今
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Step {
    pub label: &'static str,
    /// まだ動かしていなければ None
    pub state: Option<FlowActionState>,
    pub text: String,
    pub url: String,
}

impl Step {
    pub fn of(label: &'static str, r: Option<&LogRow>) -> Self {
        Self {
            label,
            state: r.map(|r| r.state),
            text: r.map(|r| r.result.clone()).unwrap_or_default(),
            url: String::new(),
        }
    }
}

/// 次に動かすもの
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Next {
    pub name: String,
    pub act: Act,
    /// 前に「できなかった」(自動では動かさない)
    pub failed: bool,
}

pub(super) fn is_done(r: &LogRow) -> bool {
    r.state == FlowActionState::Done
}

/// 会議の URL (記録に残せなかったときは、結果の文から拾う)
fn url_of(r: &LogRow) -> String {
    if r.made.starts_with("https://") {
        return r.made.clone();
    }
    let rest = r.result.find("https://").map_or("", |i| &r.result[i..]);
    rest.trim_end_matches('）').to_string()
}

/// できたか分からない・動いている途中のものがあれば、止まっている理由
pub(super) fn unsure(rows: &[LogRow], mine: impl Fn(&LogRow) -> bool) -> Option<&'static str> {
    (rows.iter().filter(|r| mine(r))).find_map(|r| match r.state {
        FlowActionState::Reserved => Some("いま動いています。少し待って開き直してください"),
        FlowActionState::Unknown => Some(
            "できたかどうか分からない動作があります。下の「実行の記録」で結果を入れると続きます",
        ),
        _ => None,
    })
}

/// 後ろの 3 段 (会議・予定・メール) の今
pub(super) struct Tail<'a> {
    rows: &'a [LogRow],
    /// 会議と予定の名前の頭 (この流れの分だけを見る)
    base: &'static str,
    /// 会議と予定の名前 (`頭+人@日時`)。人か日時が決まっていなければ None
    name: Option<String>,
    meeting: Option<&'a LogRow>,
    event: Option<&'a LogRow>,
    mail: Option<&'a LogRow>,
}

/// 後ろの段に渡す材料
pub(super) struct Talk {
    pub host: Me,
    pub topic: String,
    pub at: NaiveDateTime,
    pub minutes: u32,
}

impl<'a> Tail<'a> {
    pub fn read(
        rows: &'a [LogRow],
        base: &'static str,
        name: Option<String>,
        mail: Option<&str>,
    ) -> Self {
        let of = |kind: &str, name: Option<&str>| {
            (rows.iter()).find(|r| r.drafter == kind && Some(r.draft_id.as_str()) == name)
        };
        Self {
            rows,
            base,
            meeting: of(MEETING, name.as_deref()),
            event: of(EVENT, name.as_deref()),
            mail: of(MAIL, mail),
            name,
        }
    }

    /// できた会議の URL (無ければ空)
    pub fn url(&self) -> String {
        self.meeting
            .filter(|r| is_done(r))
            .map(url_of)
            .unwrap_or_default()
    }

    pub fn finished(&self) -> bool {
        [self.meeting, self.event, self.mail]
            .iter()
            .all(|r| r.is_some_and(is_done))
    }

    /// 同じ日時のメールを、前の会議の URL で送ってある
    pub fn mail_is_old(&self) -> bool {
        let url = self.url();
        self.mail
            .is_some_and(|r| is_done(r) && !url.is_empty() && !r.summary.contains(&url))
    }

    /// 最後に届いたメールが別の日時のもので、今の日時の分は前に送ってある (A → B → A と戻した)。
    /// 同じ用件は 2 通送らないので、顧客には B のままに見えている
    pub fn behind(&self, kind: &str) -> Option<String> {
        let last = (self.rows.iter())
            .find(|r| r.drafter == MAIL && is_done(r) && r.draft_id.starts_with(kind))?;
        let now = self.mail.filter(|r| is_done(r))?;
        let (_, at) = split_meeting_id(&last.draft_id)?;
        (last.draft_id != now.draft_id).then(|| {
            format!(
                "最後に送った案内は、別の日時（{}）のものです。今の日時の案内は前に送ってあり、もう 1 通は送らないので、日時が戻ったことは人が知らせてください",
                at.format("%Y/%m/%d %H:%M")
            )
        })
    }

    pub fn steps(&self, labels: [&'static str; 3]) -> [Step; 3] {
        let mut s = [
            Step::of(labels[0], self.meeting),
            Step::of(labels[1], self.event),
            Step::of(labels[2], self.mail),
        ];
        s[0].url = self.url();
        s
    }

    /// 前の会議が残っている知らせ
    pub fn notes(&self) -> Vec<String> {
        // 同じ人と日時の会議を作り直した分 (`人#回@日時`) は、前のものがもう無いので出さない
        let same = |id: &str| {
            split_meeting_id(id)
                .map(|(base, at)| (base.split('#').next().unwrap_or("").to_string(), at))
        };
        let now = self.name.as_deref().and_then(same);
        let old = (self.rows.iter()).filter(|r| {
            r.drafter == MEETING
                && is_done(r)
                && r.draft_id.starts_with(self.base)
                && (now.is_none() || same(&r.draft_id) != now)
        });
        old.map(|r| {
            let when = split_meeting_id(&r.draft_id).map_or_else(String::new, |(_, t)| {
                t.format("%Y/%m/%d %H:%M ").to_string()
            });
            let event = (self.rows.iter())
                .any(|e| e.drafter == EVENT && e.draft_id == r.draft_id && is_done(e));
            format!(
                "前の会議{}が残っています（{when}{}）。要らなければ、人が消してください",
                if event {
                    "と、カレンダーの予定"
                } else {
                    ""
                },
                url_of(r)
            )
        })
        .collect()
    }

    /// 次の 1 つ。材料が欠けていれば、内側の `Err` に画面へ出す文
    pub async fn next(
        &self,
        gate: &Gate,
        hs: &HubSpotClient,
        deal_id: &str,
        errand: &Errand,
        talk: Talk,
        letter: impl FnOnce(&Us, &Me, &Customer, &Slot) -> Letter + Send,
    ) -> Result<Result<Next, String>, Stopped> {
        let Some(name) = self.name.clone() else {
            return Ok(Err("人か日時が決まっていません".into()));
        };
        let failed = |r: Option<&LogRow>| r.is_some_and(|r| r.state == FlowActionState::Failed);
        let Talk {
            host,
            topic,
            at,
            minutes,
        } = talk;
        let starts_at = at.format("%Y-%m-%dT%H:%M").to_string();
        if !self.meeting.is_some_and(is_done) {
            return Ok(Ok(Next {
                name,
                failed: failed(self.meeting),
                act: Act::Meeting {
                    host: host.email,
                    guests: vec![],
                    topic,
                    starts_at,
                    minutes,
                },
            }));
        }
        let url = self.url();
        if url.is_empty() {
            return Ok(Err(
                "会議の参加の URL が記録に見つからないため、予定も案内も出せません".into(),
            ));
        }
        if !self.event.is_some_and(is_done) {
            let record = record_url(&hubspot_portal_id(), RecordType::Deal, deal_id);
            return Ok(Ok(Next {
                name,
                failed: failed(self.event),
                act: Act::Event {
                    host: host.email,
                    guests: vec![],
                    title: topic,
                    starts_at,
                    minutes,
                    body: format!("Zoom: {url}\n取引: {record}"),
                },
            }));
        }
        // メール。材料が 1 つでも欠ければ送らない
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
        Ok(match (gate.us(), to) {
            (Some(us), Ok(to)) => {
                let slot = Slot { at, minutes, url };
                Ok(Next {
                    name: errand.name(),
                    failed: failed(self.mail),
                    act: letter(&us, &host, &to, &slot).act()?,
                })
            }
            (None, _) => Err(format!(
                "当社の名前と事業部の設定（{}・{}）が無いため、案内を送れません",
                letters::COMPANY,
                letters::DIVISION
            )),
            (_, Err(why)) => Err(format!(
                "案内の宛先が 1 人に決まらないため、送れません。{why}"
            )),
        })
    }
}

/// 次の 1 つを動かす。続けてよければ true。
/// 自動では、前に「できなかった」ものと、値が変わってすぐのもの (`changed_at`) は動かさない
pub(super) async fn run_one(
    gate: &Gate,
    deal_id: &str,
    next: Next,
    changed_at: Option<DateTime<FixedOffset>>,
    by: &str,
) -> Result<bool, Stopped> {
    let moving = changed_at.is_some_and(|t| (Utc::now() - t.to_utc()).num_seconds() < SETTLE_SECS);
    if by == BY_AUTO && (next.failed || moving) {
        return Ok(false);
    }
    let r = gate.run(deal_id, &next.name, next.act, by).await?;
    Ok(r.action.state == FlowActionState::Done)
}
