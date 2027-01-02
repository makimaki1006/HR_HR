//! 練習の枠の中で、決まった文をメールで 1 通だけ送る口。送るのは門 ([`Gate::run`]) を通ったときだけ。
//!
//! - 同じ取引・同じ用件は 1 通だけ。もう送っていれば、送らずに前の結果を返す (`already`)
//! - 送られたか分からないときは、自動では送り直さない。オーナーが練習の画面で結果を入れる
//! - **確かに送っていない** とき (許可が無い・署名が無い・断られた) だけ、もう一度呼べば送る
//! - 本文は文字だけで渡す。送る人の Gmail の署名は、送る所が後ろに付ける

use chrono::NaiveDateTime;

use super::gate::{Act, Gate, Stopped};
use crate::flow::actions::FlowActResponse;

/// 用件。同じ用件かどうかは、この中身で決まる。日時のある用件は、日を決め直せば別の 1 通になる
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Errand {
    /// 商談の案内 (商談の日時)
    Invite(NaiveDateTime),
    /// 商談の前日の知らせ (商談の日時)
    DayBefore(NaiveDateTime),
    /// 契約の後の担当が決まった知らせ
    Assigned,
    /// 応募の受付 (応募の番号)
    Applied(String),
    /// 初回 MTG の案内 (MTG の日時)
    FirstMtg(NaiveDateTime),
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
            Self::Assigned => "担当決定の知らせ".into(),
            Self::Applied(id) => format!("応募の受付 {id}"),
            Self::FirstMtg(t) => at("初回MTGの案内", t),
        }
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
