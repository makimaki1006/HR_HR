//! 送った記録 (監査 DB の `notice_dm_sends`)。1 行 = 宛先 1 人の 1 日。会社名・文面は持たない (ログインの知らせは会社名の要約値)。
//!
//! 宛先が [`SWITCH`] の行は、動かし始めた・止めた時刻 (`day` に時刻)。送れなかった日を数えるときに、止めていた日を除くため。
//!
//! 書き込みは、送る前に行を取る INSERT と、結果の UPDATE (営業日 1 日に 2 回まで)、動かす・止めるを切り替えたときの 1 回だけ。
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;
use crate::flow::detect::BusinessCalendar;
use chrono::{DateTime, Duration as Span, NaiveDate, SecondsFormat, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) const SENDING: &str = "sending";
pub(super) const SENT: &str = "sent";
/// 届いたか分からない。送り直さない。
pub(super) const UNKNOWN: &str = "unknown";
/// 届いていないと分かっている。
pub(super) const FAILED: &str = "failed";
/// 知らせることが無くて送らなかった。
pub(super) const QUIET: &str = "quiet";

/// 動かし始めた・止めた時刻の行の宛先。
const SWITCH: &str = "#switch";
const ON: &str = "on";
const OFF: &str = "off";
/// 行の無い営業日を、さかのぼって数える日数。
const MISSED_DAYS: i64 = 60;

/// 種類 → (番号 → 最後に見た日)。「前に知らせた後で新しく入った」を決める。
pub(super) type Seen = BTreeMap<String, BTreeMap<String, String>>;

pub(super) struct Row {
    pub(super) status: String,
    pub(super) claim: String,
    pub(super) updated_at: DateTime<Utc>,
}

/// 今日より前の記録。
#[derive(Debug, Default, PartialEq)]
pub(super) struct Before {
    /// 最後に届いた (か、知らせることが無かった) 日に見たもの。
    pub(super) seen: Seen,
    /// 最後に届いた後で (知らせることが無かった日をまたぐ)、届いたか分からない日 (古い順)。
    pub(super) unsure: Vec<NaiveDate>,
    /// 同じく、送れなかった日。動かしていたのに行が無い営業日も入る (古い順)。
    pub(super) failed: Vec<NaiveDate>,
    /// 最後に届いた時刻。
    pub(super) sent_at: Option<DateTime<Utc>>,
}

fn text(r: &HashMap<String, Value>, k: &str) -> String {
    r.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}
fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub(super) async fn row(audit: &AuditDb, day: NaiveDate, to: &str) -> Result<Option<Row>, String> {
    let (day, to) = (day.to_string(), to.to_string());
    let rows = blocking(audit, move |t| {
        t.query(
            "SELECT status,claim,updated_at FROM notice_dm_sends WHERE day=?1 AND recipient=?2",
            &[&day, &to],
        )
    })
    .await?;
    rows.first()
        .map(|r| {
            Ok(Row {
                status: text(r, "status"),
                claim: text(r, "claim"),
                updated_at: DateTime::parse_from_rfc3339(&text(r, "updated_at"))
                    .map_err(|e| format!("updated_at: {e}"))?
                    .with_timezone(&Utc),
            })
        })
        .transpose()
}

/// 今日より前を読む。`end` は、その日の送る時間の終わり (このとき動かしていたかを見る)。
/// 行の無い日を「送れなかった日」に数えるのは、`cal` の営業日だけ (祝日・年末年始は送らないため)。
pub(super) async fn before(
    audit: &AuditDb,
    day: NaiveDate,
    to: &str,
    cal: &BusinessCalendar,
    end: impl Fn(NaiveDate) -> DateTime<Utc>,
) -> Result<Before, String> {
    let (today, me) = (day.to_string(), to.to_string());
    let (rows, switches) = blocking(audit, move |t| {
        Ok((
            t.query(
                "SELECT day,status,seen,updated_at FROM notice_dm_sends \
                 WHERE recipient=?1 AND day<?2 ORDER BY day DESC LIMIT 90",
                &[&me, &today],
            )?,
            t.query(
                "SELECT day,status,note FROM notice_dm_sends WHERE recipient=?1 ORDER BY day",
                &[&SWITCH],
            )?,
        ))
    })
    .await?;
    let time = |s: String| {
        DateTime::parse_from_rfc3339(&s)
            .map(|t| t.to_utc())
            .map_err(|e| format!("time: {e}"))
    };
    let mut out = Before::default();
    let mut have = BTreeSet::new();
    let mut seen = None;
    let mut last_sent = None;
    for r in &rows {
        let status = text(r, "status");
        let on: NaiveDate = text(r, "day").parse().map_err(|e| format!("day: {e}"))?;
        have.insert(on);
        if seen.is_none() && (status == SENT || status == QUIET) {
            seen = Some(serde_json::from_str(&text(r, "seen")).map_err(|e| format!("seen: {e}"))?);
        }
        match status.as_str() {
            SENT => {
                last_sent = Some(on);
                out.sent_at = Some(time(text(r, "updated_at"))?);
                break;
            }
            QUIET => {}
            FAILED => out.failed.push(on),
            _ => out.unsure.push(on),
        }
    }
    out.seen = seen.unwrap_or_default();
    let switches = switches
        .iter()
        .map(|r| {
            let on = text(r, "status") == ON && text(r, "note") == to;
            Ok((time(text(r, "day"))?, on))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let was_on = |at: DateTime<Utc>| {
        switches
            .iter()
            .rev()
            .find(|(t, _)| *t <= at)
            .is_some_and(|s| s.1)
    };
    let from = day - Span::days(MISSED_DAYS);
    out.failed.extend(
        from.iter_days()
            .take_while(|d| *d < day)
            .filter(|d| last_sent.is_none_or(|s| *d > s) && cal.is_business_day(*d))
            .filter(|d| !have.contains(d) && was_on(end(*d))),
    );
    out.failed.sort();
    out.unsure.sort();
    Ok(out)
}

/// 知らせが届かなかった理由。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Why {
    /// 送れなかった。
    Failed,
    /// 届いたか分からない。
    Unknown,
    /// 送る前に、宛先から外した。
    Removed,
}

/// 知らせが届かなかった宛先 1 人の 1 日。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Missed {
    pub(super) day: NaiveDate,
    pub(super) to: String,
    pub(super) why: Why,
    /// 届いたオーナーの知らせに書いてある。
    pub(super) told: bool,
    /// 宛先の行が無く、オーナーの行にだけ残っている (送る時間の間なら、まだ送り直している)。
    pub(super) no_row: bool,
}

/// 最後に `owner` へ届いた日 (無ければ 7 日前) から `until` の前日までに、届かなかった宛先 (日・宛先の順)。
/// - 宛先の行: 送れなかった・届いたか分からない。送りかけのまま [`super::STUCK_MIN`] 分たった行も分からないとする
/// - オーナーの行にだけ残っている宛先: 行を作れないまま終わった人 (記録の失敗・停止・宛先から外した)
pub(super) async fn undelivered(
    audit: &AuditDb,
    owner: &str,
    until: NaiveDate,
    now: DateTime<Utc>,
) -> Result<Vec<Missed>, String> {
    let week = (until - Span::days(7)).to_string();
    let (me, until) = (owner.to_string(), until.to_string());
    let rows = blocking(audit, move |t| {
        t.query(
            "SELECT day,recipient,status,seen,updated_at FROM notice_dm_sends \
             WHERE day<?1 AND recipient<>?2 AND day>=COALESCE((SELECT MAX(day) FROM notice_dm_sends \
             WHERE recipient=?3 AND status='sent' AND day<?1),?4) ORDER BY day,recipient",
            &[&until, &SWITCH, &me, &week],
        )
    })
    .await?;
    let day = |r: &HashMap<String, Value>| -> Result<NaiveDate, String> {
        text(r, "day").parse().map_err(|e| format!("day: {e}"))
    };
    // オーナーの行に残した宛先 (日, 宛先) → 届いた知らせに書いたか。
    let mut listed: BTreeMap<(NaiveDate, String), bool> = BTreeMap::new();
    for r in rows.iter().filter(|r| text(r, "recipient") == owner) {
        let sent = text(r, "status") == SENT;
        for (to, state) in roster_of(r)? {
            listed.insert((day(r)?, to), sent && state == super::TOLD);
        }
    }
    let mut out = Vec::new();
    for r in rows.iter().filter(|r| text(r, "recipient") != owner) {
        let key = (day(r)?, text(r, "recipient"));
        let told = listed.remove(&key).unwrap_or(false);
        let why = match text(r, "status").as_str() {
            FAILED => Why::Failed,
            UNKNOWN => Why::Unknown,
            SENDING => {
                let at = DateTime::parse_from_rfc3339(&text(r, "updated_at"))
                    .map_err(|e| format!("updated_at: {e}"))?;
                if now - at.to_utc() < Span::minutes(super::STUCK_MIN) {
                    continue;
                }
                Why::Unknown
            }
            _ => continue,
        };
        out.push(Missed {
            day: key.0,
            to: key.1,
            why,
            told,
            no_row: false,
        });
    }
    out.extend(listed.into_iter().map(|((day, to), told)| Missed {
        day,
        to,
        why: Why::Failed,
        told,
        no_row: true,
    }));
    out.sort_by(|a, b| (a.day, &a.to).cmp(&(b.day, &b.to)));
    Ok(out)
}

fn roster_of(r: &HashMap<String, Value>) -> Result<BTreeMap<String, String>, String> {
    let mut seen: Seen =
        serde_json::from_str(&text(r, "seen")).map_err(|e| format!("seen: {e}"))?;
    Ok(seen.remove(super::ROSTER).unwrap_or_default())
}

/// その日のオーナーの行に残した、朝の宛先 (行が無ければ空)。
pub(super) async fn roster(
    audit: &AuditDb,
    day: NaiveDate,
    owner: &str,
) -> Result<BTreeMap<String, String>, String> {
    let (day, owner) = (day.to_string(), owner.to_string());
    let rows = blocking(audit, move |t| {
        t.query(
            "SELECT seen FROM notice_dm_sends WHERE day=?1 AND recipient=?2",
            &[&day, &owner],
        )
    })
    .await?;
    rows.first().map_or(Ok(BTreeMap::new()), roster_of)
}

/// 動かし始めた・止めたことを残す。前と同じなら書かない。一度も動かしていなければ、止まっていることは書かない。
pub(super) async fn switch(
    audit: &AuditDb,
    owner: Option<&str>,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let (status, note) = owner.map_or((OFF, String::new()), |o| (ON, o.to_string()));
    let now = ts(now);
    blocking(audit, move |t| {
        let last = t.query(
            "SELECT status,note FROM notice_dm_sends WHERE recipient=?1 ORDER BY day DESC LIMIT 1",
            &[&SWITCH],
        )?;
        let last = last.first().map(|r| (text(r, "status"), text(r, "note")));
        let same = match &last {
            None => status == OFF,
            Some((s, n)) => s == status && *n == note,
        };
        if same {
            return Ok(());
        }
        t.execute(
            "INSERT OR REPLACE INTO notice_dm_sends \
             (day,recipient,status,claim,note,seen,created_at,updated_at) \
             VALUES (?1,?2,?3,'',?4,'{}',?1,?1)",
            &[&now, &SWITCH, &status, &note],
        )
    })
    .await
}

/// 今日の行を取る。取れたら true (前からある行は変えない)。
pub(super) async fn claim(
    audit: &AuditDb,
    day: NaiveDate,
    to: &str,
    claim: &str,
    status: &'static str,
    seen: &Seen,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let seen = serde_json::to_string(seen).map_err(|e| e.to_string())?;
    let (d, r, c, now) = (day.to_string(), to.to_string(), claim.to_string(), ts(now));
    blocking(audit, move |t| {
        t.execute(
            "INSERT OR IGNORE INTO notice_dm_sends \
             (day,recipient,status,claim,note,seen,created_at,updated_at) \
             VALUES (?1,?2,?3,?4,'',?5,?6,?6)",
            &[&d, &r, &status, &c, &seen, &now],
        )
    })
    .await?;
    Ok(row(audit, day, to)
        .await?
        .is_some_and(|r| r.claim == claim && r.status == status))
}

/// 送りかけの行に、結果を書く。
pub(super) async fn finish(
    audit: &AuditDb,
    day: NaiveDate,
    to: &str,
    claim: &str,
    status: &'static str,
    note: &str,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let (d, r, c, n, now) = (
        day.to_string(),
        to.to_string(),
        claim.to_string(),
        note.to_string(),
        ts(now),
    );
    blocking(audit, move |t| {
        t.execute(
            "UPDATE notice_dm_sends SET status=?1,note=?2,updated_at=?3 \
             WHERE day=?4 AND recipient=?5 AND claim=?6 AND status='sending'",
            &[&status, &n, &now, &d, &r, &c],
        )
    })
    .await
}
