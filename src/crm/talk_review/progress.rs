//! その日の数字の途中経過を Slack の DM で送る (2026-12-22 ユーザー決定)。
//!
//! - 営業日の 12 時・15 時・18 時 (JST)。BPO と新規営業を分けて 1 通ずつ
//! - 送り先は `TALK_REVIEW_PROGRESS_DM_EMAILS` (カンマ区切りのメール)。宛先の表 (`社員マスタ_API`) で Slack の ID に直す。
//!   Bot は新規営業のアポ通知と同じ (`TALK_REVIEW_SLACK_BOT_TOKEN`)。どちらかが無ければ送らない
//! - 数字: 発信・架電・接触・日程切り・アポ。その時刻まで (時刻はちょうど H:00 で切る)
//! - 比べる相手 (ユーザー決定): 前の営業日の同じ時刻、先週の同じ曜日の同じ時刻、先月の同じ営業日の同じ時刻までの累計
//! - 営業日は「やること」と同じ休みの表 (土日・祝日・年末年始。決まりの表の `holidays`) で決める。休みの日は送らない (D158)
//! - 発信・架電: 今日は Zoom から数えた時間帯ごとの数、過去の全日は営業KPI と同じシート、比べる時刻で切る日は
//!   Zoom の時間帯ごとの数 (`dial_breakdown`)。接触・日程切り: 接触の印 (`call_contact_marks`) を時刻で区切る。
//!   アポ: アポ日確定に入った時刻 (`counts` の控え)
//! - 同じ枠を二度送らない: 送った枠はプロセス内に覚える。再起動を挟んだら、DM の今日の投稿を読んで同じ見出しがあれば送らない
//!   (読めなければ、その枠の時刻より後に起動したときは送らない)

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Duration as CDuration, NaiveDate, Utc};

use super::config::TalkReviewConfig;
use super::store::ts_text;
use super::zoom::ZoomClient;
use crate::audit::AuditDb;
use crate::flow::detect::BusinessCalendar;
use crate::hubspot::HubSpotClient;

/// 送る時刻 (JST の時)
pub const SLOTS: [u32; 3] = [12, 15, 18];
/// 枠の時刻からこの分までに送る (過ぎたら送らない)
const SLOT_WINDOW_MIN: i64 = 40;

/// 1 つの期間の数
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Nums {
    pub calls: u32,
    pub dials: u32,
    pub contacts: u32,
    pub proposal_calls: u32,
    pub apo: u32,
}

impl Nums {
    fn add(&mut self, o: &Nums) {
        self.calls += o.calls;
        self.dials += o.dials;
        self.contacts += o.contacts;
        self.proposal_calls += o.proposal_calls;
        self.apo += o.apo;
    }
}

/// チームごとの数字の一式
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub today: Nums,
    pub prev_day: Nums,
    pub last_week: Nums,
    pub month: Nums,
    pub last_month: Nums,
    pub last_month_total: Nums,
}

fn month_start(d: NaiveDate) -> NaiveDate {
    d.with_day(1).expect("day 1")
}

fn prev_month_start(d: NaiveDate) -> NaiveDate {
    month_start(month_start(d) - CDuration::days(1))
}

/// 月の何営業日目か (1 から)
pub fn business_index(d: NaiveDate, cal: &BusinessCalendar) -> u32 {
    month_start(d)
        .iter_days()
        .take_while(|x| *x <= d)
        .filter(|x| cal.is_business_day(*x))
        .count() as u32
}

/// 先月の n 営業日目 (足りなければ先月の最後の営業日)
pub fn nth_business_day_of_prev_month(d: NaiveDate, n: u32, cal: &BusinessCalendar) -> NaiveDate {
    let start = prev_month_start(d);
    let end = month_start(d) - CDuration::days(1);
    let days: Vec<NaiveDate> = start
        .iter_days()
        .take_while(|x| *x <= end)
        .filter(|x| cal.is_business_day(*x))
        .collect();
    days.get(n.saturating_sub(1) as usize)
        .or(days.last())
        .copied()
        .unwrap_or(end)
}

/// 月の残りの営業日 (今日を含まない)
pub fn remaining_business_days(d: NaiveDate, cal: &BusinessCalendar) -> u32 {
    let next = month_start(month_start(d) + CDuration::days(32));
    (d + CDuration::days(1))
        .iter_days()
        .take_while(|x| *x < next)
        .filter(|x| cal.is_business_day(*x))
        .count() as u32
}

/// JST の日の H:00 (UTC)
fn jst_at(d: NaiveDate, hour: u32) -> DateTime<Utc> {
    d.and_hms_opt(0, 0, 0).expect("midnight").and_utc() - CDuration::hours(9)
        + CDuration::hours(hour as i64)
}

/// 前回比の表示 (▲▼ と割合。色に頼らない)
fn diff(now: u32, base: u32) -> String {
    if base == 0 {
        return if now == 0 { "±0".into() } else { "—".into() };
    }
    let pct = (now as f64 - base as f64) / base as f64 * 100.0;
    if pct.abs() < 0.5 {
        "±0%".into()
    } else if pct > 0.0 {
        format!("▲{:.0}%", pct)
    } else {
        format!("▼{:.0}%", -pct)
    }
}

fn md(d: NaiveDate) -> String {
    let w = ["月", "火", "水", "木", "金", "土", "日"][d.weekday().num_days_from_monday() as usize];
    format!("{}/{}({w})", d.month(), d.day())
}

/// 表の 1 行 (見出しと、数の取り出し方)
type Row = (&'static str, fn(&Nums) -> u32);

/// 桁区切り
fn comma(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 1 通の本文 (純粋)
pub fn message(
    team: &str,
    today: NaiveDate,
    hour: u32,
    r: &Report,
    cal: &BusinessCalendar,
) -> String {
    let p = cal.sub(today, 1);
    let w = today - CDuration::days(7);
    let n = business_index(today, cal);
    let l = nth_business_day_of_prev_month(today, n, cal);
    // 項目名は全角 4 文字の幅にそろえる (コードブロックで列がずれないように)
    let rows: [Row; 5] = [
        ("発信　　", |x| x.calls),
        ("架電　　", |x| x.dials),
        ("接触　　", |x| x.contacts),
        ("日程切り", |x| x.proposal_calls),
        ("アポ　　", |x| x.apo),
    ];
    let mut s = format!(
        "{}\n今日 {hour}:00 まで ｜ 前の営業日 {} の同じ時刻 (差) ｜ 先週 {} の同じ時刻 (差)\n```\n",
        headline(team, today, hour),
        md(p),
        md(w),
    );
    for (name, f) in rows {
        s.push_str(&format!(
            "{name} {:>7} ｜ {:>7} {:>6} ｜ {:>7} {:>6}\n",
            comma(f(&r.today)),
            comma(f(&r.prev_day)),
            diff(f(&r.today), f(&r.prev_day)),
            comma(f(&r.last_week)),
            diff(f(&r.today), f(&r.last_week)),
        ));
    }
    s.push_str(&format!(
        "```\n今月 ({n} 営業日目 {hour}:00 まで) ｜ 先月の同じ営業日 {} {hour}:00 まで (差)\n```\n",
        md(l)
    ));
    for (name, f) in rows {
        s.push_str(&format!(
            "{name} {:>7} ｜ {:>7} {:>6}\n",
            comma(f(&r.month)),
            comma(f(&r.last_month)),
            diff(f(&r.month), f(&r.last_month)),
        ));
    }
    s.push_str("```\n");
    let left = remaining_business_days(today, cal);
    let total = r.last_month_total.apo;
    let rest = total.saturating_sub(r.month.apo);
    if left > 0 && total > 0 {
        s.push_str(&format!(
            "先月のアポは月で {} 件。今月が並ぶには、明日からの {left} 営業日で残り {} 件、1 日あたり {:.1} 件 (今日のこの後の分を除く)\n",
            comma(total),
            comma(rest),
            rest as f64 / left as f64
        ));
    }
    s
}

/// 見出しの文 (同じ枠を二度送らないための目印)
fn headline(team: &str, today: NaiveDate, hour: u32) -> String {
    format!("*{team}　{} {hour}:00 時点の途中経過*", md(today))
}

pub struct Progress {
    audit: AuditDb,
    client: Arc<HubSpotClient>,
    zoom: Arc<ZoomClient>,
    cfg: TalkReviewConfig,
    http: reqwest::Client,
    token: String,
    emails: Vec<String>,
    sheet: Arc<dyn super::slack_bot::SheetSource>,
    started: DateTime<Utc>,
    sent: HashSet<(NaiveDate, u32)>,
}

pub fn spawn(
    audit: AuditDb,
    client: Arc<HubSpotClient>,
    zoom: Arc<ZoomClient>,
    cfg: TalkReviewConfig,
) {
    let text = |k: &str| {
        std::env::var(k)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let Some(emails) = text("TALK_REVIEW_PROGRESS_DM_EMAILS") else {
        return;
    };
    let Some(token) = text("TALK_REVIEW_SLACK_BOT_TOKEN").filter(|t| t.starts_with("xoxb-")) else {
        tracing::warn!("talk review: Slack の Bot の鍵が無いため途中経過の DM を送りません");
        return;
    };
    let Some(sheet_id) = text("TALK_REVIEW_SLACK_ROUTING_SHEET_ID") else {
        tracing::warn!("talk review: 宛先の表が無いため途中経過の DM を送りません");
        return;
    };
    let sheet: Arc<dyn super::slack_bot::SheetSource> =
        match crate::db::sheets_client::SheetsClient::from_env_for(sheet_id) {
            Ok(c) => Arc::new(c),
            Err(e) => {
                tracing::warn!(error = %e, "talk review: 宛先の表を読めないため途中経過の DM を送りません");
                return;
            }
        };
    let Ok(http) = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
    else {
        return;
    };
    let mut p = Progress {
        audit,
        client,
        zoom,
        cfg,
        http,
        token,
        emails: emails
            .split(',')
            .map(|e| e.trim().to_lowercase())
            .filter(|e| !e.is_empty())
            .collect(),
        sheet,
        started: Utc::now(),
        sent: HashSet::new(),
    };
    tracing::info!(to = p.emails.len(), "talk review: progress dm enabled");
    tokio::spawn(async move {
        loop {
            p.tick(Utc::now()).await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

impl Progress {
    async fn tick(&mut self, now: DateTime<Utc>) {
        let jst = now + CDuration::hours(9);
        let today = jst.date_naive();
        let Some(&hour) = SLOTS.iter().find(|h| {
            let at = jst_at(today, **h);
            now >= at && now < at + CDuration::minutes(SLOT_WINDOW_MIN)
        }) else {
            return;
        };
        if self.sent.contains(&(today, hour)) {
            return;
        }
        let cal = crate::flow::worker::FlowState::global()
            .calendar(Some(&self.audit))
            .await;
        if !cal.is_business_day(today) {
            self.sent.insert((today, hour));
            return;
        }
        let to = match self.slack_ids().await {
            Some(v) if !v.is_empty() => v,
            _ => {
                tracing::warn!("talk review: 途中経過の送り先の Slack の ID が見つかりません");
                self.sent.insert((today, hour));
                return;
            }
        };
        let reports = match self.collect(today, hour, &cal).await {
            Some(r) => r,
            // まだ数がそろっていない (次の 1 分でやり直す)
            None => return,
        };
        for user in &to {
            for (team, r) in &reports {
                let head = headline(team, today, hour);
                match self.already_sent(user, &head, today, hour).await {
                    Some(true) => continue,
                    Some(false) => {}
                    // 読めない: この枠の時刻より後に起動したなら、前の起動で送ったかもしれないので送らない
                    None if self.started > jst_at(today, hour) => continue,
                    None => {}
                }
                let body = serde_json::json!({"channel": user, "text": message(team, today, hour, r, &cal)});
                if let Err(e) = super::slack_bot::chat_post(
                    &self.http,
                    super::slack_bot::SLACK_API,
                    &self.token,
                    &body,
                )
                .await
                {
                    tracing::warn!(error = %e.reason, "talk review: progress dm failed");
                }
            }
        }
        tracing::info!(%today, hour, "talk review: progress dm sent");
        self.sent.insert((today, hour));
    }

    /// 送り先のメール → Slack の ID (宛先の表 `社員マスタ_API`)
    async fn slack_ids(&self) -> Option<Vec<String>> {
        let staff = self.sheet.table(super::slack_bot::TAB_STAFF).await.ok()?;
        Some(
            self.emails
                .iter()
                .filter_map(|e| super::slack_bot::slack_ids_of(&staff, e).into_iter().next())
                .collect(),
        )
    }

    /// DM の今日の投稿に同じ見出しがあるか。読めなければ None
    async fn already_sent(
        &self,
        user: &str,
        head: &str,
        today: NaiveDate,
        hour: u32,
    ) -> Option<bool> {
        let api = super::slack_bot::SLACK_API;
        let open: serde_json::Value = self
            .http
            .post(format!("{api}/conversations.open"))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({"users": user}))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        let ch = open.pointer("/channel/id")?.as_str()?.to_string();
        let oldest = jst_at(today, hour).timestamp().to_string();
        let v: serde_json::Value = self
            .http
            .get(format!("{api}/conversations.history"))
            .bearer_auth(&self.token)
            .query(&[
                ("channel", ch.as_str()),
                ("oldest", oldest.as_str()),
                ("limit", "50"),
            ])
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        if v.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
            return None;
        }
        Some(
            v.get("messages")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|a| {
                    a.iter().any(|m| {
                        m.get("text")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|t| t.starts_with(head))
                    })
                }),
        )
    }

    /// チームごとの数字。発信の時間帯の取り込み・アポの数えが済んでいなければ None
    async fn collect(
        &self,
        today: NaiveDate,
        hour: u32,
        cal: &BusinessCalendar,
    ) -> Option<Vec<(String, Report)>> {
        let bg = self.client.background();
        let list = crate::crm::owners::fetch_all(&bg).await.ok()?;
        let members = super::worker::team_members(&list.owners, &self.cfg.teams);
        let teams: Vec<(String, HashSet<String>)> = vec![
            (
                "BPO".to_string(),
                members
                    .iter()
                    .filter(|m| TalkReviewConfig::is_bpo_team(&m.team))
                    .map(|m| m.id.clone())
                    .collect(),
            ),
            (
                "新規営業".to_string(),
                members
                    .iter()
                    .filter(|m| !TalkReviewConfig::is_bpo_team(&m.team))
                    .map(|m| m.id.clone())
                    .collect(),
            ),
        ];
        let owner_map = super::live_dials::owner_by_email(&list.owners);
        let prev = cal.sub(today, 1);
        let week = today - CDuration::days(7);
        let l = nth_business_day_of_prev_month(today, business_index(today, cal), cal);
        let m1 = month_start(today);
        let lm1 = prev_month_start(today);

        // 発信・架電: 時刻で切る日 (今日・前の営業日・先週・先月の同じ営業日) は時間帯ごと
        let live =
            super::live_dials::live_today(self.zoom.clone(), owner_map.clone(), today).await?;
        let mut hourly: HashMap<NaiveDate, Vec<super::dial_breakdown::HourCell>> = HashMap::new();
        for d in [today, prev, week, l] {
            match super::dial_breakdown::resolve_hourly(
                Some(self.zoom.clone()),
                owner_map.clone(),
                d,
                d,
                today,
                Some(&live),
            ) {
                super::dial_breakdown::HourlyOutcome::Ready(v) => {
                    hourly.insert(d, v);
                }
                _ => return None,
            }
        }
        let cut = |d: NaiveDate, set: &HashSet<String>| -> Nums {
            let mut n = Nums::default();
            for (o, _, h, c, k) in hourly.get(&d).into_iter().flatten() {
                if u32::from(*h) < hour && set.contains(o) {
                    n.calls += c;
                    n.dials += k;
                }
            }
            n
        };
        // 全日はシート (営業KPI と同じ)
        let sheet = |from: NaiveDate, to: NaiveDate| async move {
            if from > to {
                return Some(super::dials::Dials::default());
            }
            super::dials::load(from, to, today).await
        };
        let this_full = sheet(m1, today - CDuration::days(1)).await?;
        let last_full = sheet(lm1, l - CDuration::days(1)).await?;
        let last_all = sheet(lm1, m1 - CDuration::days(1)).await?;
        let sum_sheet = |d: &super::dials::Dials, set: &HashSet<String>| -> Nums {
            Nums {
                calls: set
                    .iter()
                    .map(|o| d.calls_by_owner.get(o).copied().unwrap_or(0))
                    .sum(),
                dials: set
                    .iter()
                    .map(|o| d.by_owner.get(o).copied().unwrap_or(0))
                    .sum(),
                ..Default::default()
            }
        };

        // 接触・日程切り: 接触の印を時刻で区切る
        let windows: Vec<(DateTime<Utc>, DateTime<Utc>)> = vec![
            (jst_at(today, 0), jst_at(today, hour)),
            (jst_at(prev, 0), jst_at(prev, hour)),
            (jst_at(week, 0), jst_at(week, hour)),
            (jst_at(m1, 0), jst_at(today, hour)),
            (jst_at(lm1, 0), jst_at(l, hour)),
            (jst_at(lm1, 0), jst_at(m1, 0)),
        ];
        let w2 = windows.clone();
        let aggs = super::store::blocking(&self.audit, move |t| {
            w2.iter()
                .map(|(a, b)| super::contact_store::aggregate(t, &ts_text(*a), &ts_text(*b)))
                .collect::<Result<Vec<_>, String>>()
        })
        .await
        .ok()?;

        // アポ: アポ日確定に入った時刻
        let (deals, counting) = super::routes::shared().counts.deals_in(lm1, today);
        if !counting.is_empty() {
            return None;
        }

        let mut out = Vec::new();
        for (team, set) in teams {
            let contact = |i: usize| -> Nums {
                let mut n = Nums::default();
                for (o, a) in &aggs[i] {
                    if set.contains(o) {
                        n.contacts += a.contacts;
                        n.proposal_calls += a.proposal_calls;
                    }
                }
                n
            };
            let apo = |i: usize| -> u32 {
                let (a, b) = (
                    windows[i].0.timestamp_millis(),
                    windows[i].1.timestamp_millis(),
                );
                deals
                    .iter()
                    .filter(|d| d.entered_ms >= a && d.entered_ms < b)
                    .filter(|d| d.who.first().is_some_and(|w| set.contains(w)))
                    .count() as u32
            };
            let pick = |i: usize, dials: Nums| -> Nums {
                let c = contact(i);
                Nums {
                    calls: dials.calls,
                    dials: dials.dials,
                    contacts: c.contacts,
                    proposal_calls: c.proposal_calls,
                    apo: apo(i),
                }
            };
            let mut month_d = sum_sheet(&this_full, &set);
            month_d.add(&cut(today, &set));
            let mut last_d = sum_sheet(&last_full, &set);
            last_d.add(&cut(l, &set));
            out.push((
                team,
                Report {
                    today: pick(0, cut(today, &set)),
                    prev_day: pick(1, cut(prev, &set)),
                    last_week: pick(2, cut(week, &set)),
                    month: pick(3, month_d),
                    last_month: pick(4, last_d),
                    last_month_total: pick(5, sum_sheet(&last_all, &set)),
                },
            ));
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 休みは「やること」と同じ表で決める (D158)。
    #[test]
    fn holidays_do_not_count_as_business_days() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        let (days, yearly) = crate::flow::rules::FlowConfig::default_rules().holiday_set();
        let cal = BusinessCalendar::new(days, yearly);
        // 1/4 (月) が最初の営業日。1/11 は成人の日
        assert_eq!(business_index(d("2027-01-04"), &cal), 1);
        assert_eq!(business_index(d("2027-01-12"), &cal), 6);
        // 12/29 からは休みなので、12/28 の後に営業日は残らない
        assert_eq!(remaining_business_days(d("2026-12-28"), &cal), 0);
        // 11/3 と 11/23 は祝日
        let nth = |n| nth_business_day_of_prev_month(d("2026-12-01"), n, &cal);
        assert_eq!((nth(1), nth(2)), (d("2026-11-02"), d("2026-11-04")));
        let text = message("架空", d("2027-01-12"), 12, &Report::default(), &cal);
        assert!(text.contains("前の営業日 1/8(金)"), "{text}");
        assert!(text.contains("今月 (6 営業日目"), "{text}");
    }
}
