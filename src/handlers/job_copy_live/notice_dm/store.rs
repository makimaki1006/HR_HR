//! 送った記録 (監査 DB の `notice_dm_sends`)。1 行 = 宛先 1 人の 1 日。会社名・文面は持たない (ログインの知らせは会社名の要約値)。
//!
//! 書き込みは、送る前に行を取る INSERT と、結果の UPDATE だけ (平日 1 日に 2 回まで)。
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub(super) const SENDING: &str = "sending";
pub(super) const SENT: &str = "sent";
/// 届いたか分からない。送り直さない。
pub(super) const UNKNOWN: &str = "unknown";
/// 届いていないと分かっている。
pub(super) const FAILED: &str = "failed";
/// 知らせることが無くて送らなかった。
pub(super) const QUIET: &str = "quiet";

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
    /// その後で、届いたか分からない日・送れなかった日 (古い順)。
    pub(super) unsure: Vec<NaiveDate>,
    pub(super) failed: Vec<NaiveDate>,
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

pub(super) async fn before(audit: &AuditDb, day: NaiveDate, to: &str) -> Result<Before, String> {
    let (day, to) = (day.to_string(), to.to_string());
    let rows = blocking(audit, move |t| {
        t.query(
            "SELECT day,status,seen FROM notice_dm_sends WHERE recipient=?1 AND day<?2 \
             ORDER BY day DESC LIMIT 60",
            &[&to, &day],
        )
    })
    .await?;
    let mut out = Before::default();
    for r in &rows {
        let status = text(r, "status");
        if status == SENT || status == QUIET {
            out.seen = serde_json::from_str(&text(r, "seen")).map_err(|e| format!("seen: {e}"))?;
            break;
        }
        let day: NaiveDate = text(r, "day").parse().map_err(|e| format!("day: {e}"))?;
        if status == FAILED {
            out.failed.push(day);
        } else {
            out.unsure.push(day);
        }
    }
    out.unsure.reverse();
    out.failed.reverse();
    Ok(out)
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
