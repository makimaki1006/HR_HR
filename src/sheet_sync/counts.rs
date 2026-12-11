//! 採用管理表の行から、取引の応募数・面接数・内定数・採用数を数える。
//!
//! 応募者 ID は使わない (行のステータスと日付だけで数える)。HubSpot の応募とつなぐ必要が無い。
//! 数え方 (2026-12-07 ユーザー決定。面接数は暫定で、あとで要件定義する):
//! - 応募数: 採用管理表の行数 (氏名のある行)。シートに載っていない応募は入らない
//! - 面接設定数: 面接日が入っている行と、面接数に入る行
//! - 面接数: 面接が終わった行。面接を飛ばして内定・採用になった行も数える。面接日があっても辞退の行は入れない
//! - 内定数: 内定・内定辞退・採用の行。内定のあとに辞退した行も入れる
//! - 採用数: 採用の行。内定のあとに辞退した行は入れない
//!
//! 期間は 2 通りを並べて出す: 取引の契約期間 (契約開始日〜契約満了日) に応募受付日が入る行だけと、シートの全行。

use chrono::NaiveDate;

use super::normalize::{SheetRow, SheetStatus};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub applications: usize,
    pub interviews_set: usize,
    pub interviews: usize,
    pub offers: usize,
    pub hires: usize,
}

impl Counts {
    fn add(&mut self, r: &SheetRow, today: NaiveDate) {
        self.applications += 1;
        let done = interviewed(r, today);
        if done || r.interview1.is_some() || r.interview2.is_some() {
            self.interviews_set += 1;
        }
        if done {
            self.interviews += 1;
        }
        if offered(r) {
            self.offers += 1;
        }
        if hired(r) {
            self.hires += 1;
        }
    }
}

/// 採用になった行。ステータスが採用 (入社を含む)、または入社日があり辞退していない行
pub fn hired(r: &SheetRow) -> bool {
    use SheetStatus::*;
    match r.status {
        Some(Hired) => true,
        Some(OfferDeclined | Declined | InterviewDeclined | DeclinedAfterInterview | NoResponse) => {
            false
        }
        _ => r.join.is_some(),
    }
}

/// 内定が出た行。内定・内定辞退・採用のステータス、または内定日・入社日がある行
pub fn offered(r: &SheetRow) -> bool {
    use SheetStatus::*;
    matches!(r.status, Some(WaitingAcceptance | OfferDeclined | Hired))
        || r.offer.is_some()
        || hired(r)
}

/// 面接が終わった行 (暫定)。
/// - 面接の後のステータス (面接済・面接不採用・面接後辞退) か、内定・採用まで進んだ行 (面接を飛ばしても数える)
/// - または面接日が今日より前で、辞退・連絡が取れない・書類不採用・ペルソナ外でない行
pub fn interviewed(r: &SheetRow, today: NaiveDate) -> bool {
    use SheetStatus::*;
    if matches!(
        r.status,
        Some(Interviewed | InterviewRejected | DeclinedAfterInterview)
    ) || offered(r)
    {
        return true;
    }
    let not_attended = matches!(
        r.status,
        Some(Declined | InterviewDeclined | NoResponse | DocRejected | OutOfPersona)
    );
    !not_attended && r.last_interview().is_some_and(|d| d < today)
}

/// 1 つの取引の集計
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DealCounts {
    /// シートの全行
    pub all: Counts,
    /// 契約期間に応募受付日が入る行。契約期間が無ければ None
    pub period: Option<Counts>,
    /// 応募受付日が読めず、契約期間で数えられなかった行の数
    pub no_received: usize,
}

/// 行を数える。`period` は (契約開始日, 契約満了日)、両端を含む
pub fn count(rows: &[SheetRow], period: Option<(NaiveDate, NaiveDate)>, today: NaiveDate) -> DealCounts {
    let mut out = DealCounts {
        period: period.map(|_| Counts::default()),
        ..Default::default()
    };
    for r in rows {
        out.all.add(r, today);
        if let (Some((from, to)), Some(c)) = (period, out.period.as_mut()) {
            match r.received {
                Some(d) if d >= from && d <= to => c.add(r, today),
                Some(_) => {}
                None => out.no_received += 1,
            }
        }
    }
    out
}

/// 取引の応募者管理シート URL から (スプレッドシート ID, タブの gid) を取り出す
pub fn parse_sheet_url(url: &str) -> Option<(String, Option<i64>)> {
    // 「/spreadsheets/d/<ID>」と、ログイン中のアカウント番号が入った「/spreadsheets/u/1/d/<ID>」の両方
    let after = url.split("/spreadsheets/").nth(1)?;
    let rest = after.split("d/").nth(1)?;
    let id: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if id.is_empty() {
        return None;
    }
    let gid = url
        .rsplit("gid=")
        .next()
        .filter(|_| url.contains("gid="))
        .and_then(|s| {
            s.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok()
        });
    Some((id, gid))
}
