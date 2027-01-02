//! 練習の枠の中で、決まった文をメールで 1 通だけ送る口。送るのは門 ([`Gate::run`]) を通ったときだけ。
//!
//! - 同じ取引・同じ用件は 1 通だけ。もう送っていれば、送らずに前の結果を返す (`already`)
//! - 送られたか分からないときは、自動では送り直さない。オーナーが練習の画面で結果を入れる
//! - **確かに送っていない** とき (許可が無い・署名が無い・断られた) だけ、もう一度呼べば送る
//! - 本文は文字だけで渡す。送る人の Gmail の署名は、送る所が後ろに付ける

use chrono::NaiveDateTime;

use super::gate::{Act, Gate, Stopped};
use super::letters::Change;
use super::store::LogRow;
use crate::flow::actions::{FlowActResponse, FlowActionState};

/// 初回 MTG の案内の名前の頭
pub(super) const FIRST_MTG: &str = "初回MTGの案内";

/// 用件。同じ用件かどうかは、この中身で決まる。日時のある用件は、日を決め直せば別の 1 通になる
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Errand {
    /// 商談の案内 (商談の日時)
    Invite(NaiveDateTime),
    /// 商談の前日の知らせ (商談の日時)
    DayBefore(NaiveDateTime),
    /// 応募の受付 (応募の番号)
    Applied(String),
    /// 担当の挨拶と初回 MTG の案内 (MTG の日時, 前に出した案内の数)。数は [`first_mtg_turn`] が決める
    FirstMtg(NaiveDateTime, usize),
}

/// 商談の案内の名前の頭
pub const INVITE: &str = "商談の案内";

impl Errand {
    /// 記録の中での名前
    pub fn name(&self) -> String {
        let at = |base: &str, t: &NaiveDateTime| format!("{base}@{}", t.format("%Y-%m-%dT%H:%M"));
        match self {
            Self::Invite(t) => at(INVITE, t),
            Self::DayBefore(t) => at("前日の知らせ", t),
            Self::Applied(id) => format!("応募の受付 {id}"),
            Self::FirstMtg(t, 0) => at(FIRST_MTG, t),
            Self::FirstMtg(t, n) => format!("{}#{n}", at(FIRST_MTG, t)),
        }
    }
}

/// 初回 MTG の案内を、いま出すか
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Turn {
    /// 一番新しい案内が、今の日時・担当・会議のもの (送っている途中・分からないままも)
    Same,
    /// 中身の違う前の案内が、届いたか分からないまま (途中も)。結果が決まるまで次を出さない
    Unsure,
    /// 出す。前に別の中身で届いていれば、何が変わったか
    Send(Errand, Option<Change>),
}

/// 一番新しく出した案内と、今の日時・担当・会議の URL を比べて決める (`log` は新しい順)。
/// 日時だけで見ると、A → B → A と戻したときや、担当だけを替えたときに、古い案内が最後に届いたままになる
pub(super) fn first_mtg_turn(log: &[LogRow], at: NaiveDateTime, from: &str, url: &str) -> Turn {
    let sent: Vec<_> = (log.iter())
        .filter(|r| r.drafter == "practice_mail" && r.draft_id.starts_with(FIRST_MTG))
        .filter(|r| r.state != FlowActionState::Failed)
        .collect();
    let next = Errand::FirstMtg(at, sent.len());
    let Some(last) = sent.first() else {
        return Turn::Send(next, None);
    };
    let day = Errand::FirstMtg(at, 0).name();
    let change = Change {
        time: last.draft_id.split('#').next() != Some(day.as_str()),
        person: !last.summary.contains(&format!("の{from}と申します。")),
    };
    let same_url = (last.summary.lines()).any(|l| l.strip_prefix("URL：") == Some(url));
    if !change.time && !change.person && same_url {
        Turn::Same
    } else if last.state == FlowActionState::Done {
        Turn::Send(next, Some(change))
    } else {
        Turn::Unsure
    }
}

/// 送る 1 通
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    /// 送る人 (CRM のメールで Gmail の許可を押した本人)
    pub from: String,
    pub to: String,
    pub subject: String,
    /// 署名を除いた本文 (文字だけ)
    pub body: String,
}

impl Letter {
    /// 門に渡す形にする。件名か本文が空、件名に改行があれば断る
    pub fn act(self) -> Result<Act, Stopped> {
        let empty = self.subject.trim().is_empty() || self.body.trim().is_empty();
        if empty || self.subject.contains(['\r', '\n']) {
            return Err("件名か本文が空か、件名に改行が入っています".into());
        }
        Ok(Act::Mail {
            from: self.from,
            to: vec![self.to],
            cc: vec![],
            bcc: vec![],
            subject: self.subject,
            body: self.body,
        })
    }
}

/// 1 通だけ送る。`Err` は門で止まったとき (何も送っていない)
pub async fn send(
    gate: &Gate,
    deal_id: &str,
    errand: &Errand,
    letter: Letter,
    by: &str,
) -> Result<FlowActResponse, Stopped> {
    gate.run(deal_id, &errand.name(), letter.act()?, by).await
}
