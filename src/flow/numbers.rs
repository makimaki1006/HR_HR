//! 毎朝の数のうち、人ごと・日ごとの 5 つの数だけを受け取る口 (A01 目標の案・A15 1on1 の材料)。
//!
//! - 毎朝の数の DB (約 5GB) はアプリに置かない。Mac の毎朝の回が `scripts/rikurozi_night/send_numbers.py` で、
//!   直近 5 か月ぶんの集計 (約 0.2MB) だけを送る。顧客の名前・取引の番号・通話の中身は入っていない
//! - 保存は監査 Turso の `flow_settings` の 1 行 (鍵 [`KEY`])。毎朝 1 回、前の分と入れ替える
//! - 口は鍵 [`ENV_TOKEN`] があるときだけ開く (`/api/flow/numbers`。ログインの外)。中身を返す口は無い
//! - `RIKUROZI_OPS_DB_PATH` があれば、今までどおり DB を直接読む (手元の確かめ用)

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;
use crate::rikurozi_ops::targets::{
    db_path_from_env, gaps, read_actuals, read_by_owner, Actuals, MemberActual,
};
use crate::AppState;

/// 受け取る口の鍵 (未設定なら口は開かない)
pub const ENV_TOKEN: &str = "FLOW_NUMBERS_TOKEN";
/// 保存する鍵 (`flow_settings`)
pub const KEY: &str = "daily_numbers";
/// 本文の上限。監査 Turso の 1 行に入る大きさにする
pub const BODY_LIMIT: usize = 900_000;
/// 読んだ集計を覚える時間
const TTL: Duration = Duration::from_secs(10 * 60);

/// 1 人分。`days` は (初日からの日数, 架電, 接触, アポ, 商談, 成約)。全部 0 の日は入っていない
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub department: String,
    /// 送った日の所属 (無ければ空)
    pub unit_id: String,
    pub unit: String,
    /// 抜けた日 (YYYY-MM-DD。いる人は空)
    pub left_on: String,
    /// HubSpot の担当者の番号
    pub owners: Vec<String>,
    pub days: Vec<(u32, u32, u32, u32, u32, u32)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Numbers {
    pub version: u32,
    /// `days` の初日
    pub from: String,
    /// 数の最後の日
    pub until: String,
    /// 取り込みの台帳 (元, 始まり, 終わり)。抜けている日を見つけるために使う
    pub imports: Vec<(String, String, String)>,
    pub people: Vec<Person>,
}

impl Numbers {
    /// 形を確かめる。理由は値を含まない文だけ
    fn check(&self, today: NaiveDate) -> Result<(NaiveDate, NaiveDate), &'static str> {
        if self.version != 1 {
            return Err("知らない版です");
        }
        let day = |s: &str| s.parse::<NaiveDate>().map_err(|_| "日付の形が違います");
        let (from, until) = (day(&self.from)?, day(&self.until)?);
        if from > until || until > today {
            return Err("日付の範囲が違います");
        }
        for (_, a, b) in &self.imports {
            day(a)?;
            day(b)?;
        }
        let last = (until - from).num_days();
        if self.people.iter().all(|p| p.days.is_empty()) {
            return Err("数が 1 件もありません");
        }
        if (self.people.iter().flat_map(|p| &p.days)).any(|d| i64::from(d.0) > last) {
            return Err("範囲の外の日があります");
        }
        Ok((from, until))
    }

    /// `[a, b)` のうち、数のそろっていない期間。送られた範囲より前の日も入る
    fn missing(&self, a: NaiveDate, b: NaiveDate) -> Vec<(NaiveDate, NaiveDate)> {
        let (Ok(first), Ok(last)) = (self.from.parse::<NaiveDate>(), self.until.parse()) else {
            return vec![(a, b)];
        };
        let done: Vec<(String, NaiveDate, NaiveDate)> = (self.imports.iter())
            .filter_map(|(s, x, y)| {
                let x = x.parse::<NaiveDate>().ok()?.max(first);
                Some((s.clone(), x, y.parse::<NaiveDate>().ok()?.min(last)))
            })
            .collect();
        gaps(&done, a, b)
    }

    /// 1 人の `[a, b)` の日ごとの数
    fn days_of<'a>(
        &'a self,
        p: &'a Person,
        a: NaiveDate,
        b: NaiveDate,
    ) -> impl Iterator<Item = (NaiveDate, [u64; 5])> + 'a {
        let first = self.from.parse::<NaiveDate>().unwrap_or(NaiveDate::MAX);
        p.days.iter().filter_map(move |d| {
            let day = first.checked_add_days(chrono::Days::new(u64::from(d.0)))?;
            (day >= a && day < b).then(|| (day, [d.1, d.2, d.3, d.4, d.5].map(u64::from)))
        })
    }

    fn by_owner(&self, a: NaiveDate, b: NaiveDate) -> Option<HashMap<String, [u64; 5]>> {
        if !self.missing(a, b).is_empty() {
            return None;
        }
        let mut out: HashMap<String, [u64; 5]> = HashMap::new();
        for p in &self.people {
            let mut sum = [0u64; 5];
            for (_, n) in self.days_of(p, a, b) {
                add(&mut sum, n);
            }
            for o in &p.owners {
                out.insert(o.clone(), sum);
            }
        }
        Some(out)
    }

    /// 所属は送った日のもの (`month_start` が先の日なら、まだ決まっていない異動は入らない)
    fn actuals(&self, a: NaiveDate, b: NaiveDate, month_start: NaiveDate) -> Actuals {
        let mut out = Actuals {
            missing: self.missing(a, b),
            ..Actuals::default()
        };
        for p in &self.people {
            let left = (p.left_on.parse::<NaiveDate>()).is_ok_and(|d| d <= month_start);
            let mut months: BTreeMap<String, [u64; 5]> = BTreeMap::new();
            for (day, n) in self.days_of(p, a, b) {
                add(
                    months.entry(day.format("%Y-%m").to_string()).or_default(),
                    n,
                );
            }
            months.retain(|_, n| n.iter().any(|x| *x > 0));
            if months.is_empty() {
                if !left && !p.unit_id.is_empty() {
                    *out.no_actuals.entry(p.department.clone()).or_default() += 1;
                }
                continue;
            }
            let mut totals = [0u64; 5];
            for (month, n) in &months {
                add(&mut totals, *n);
                let key = (p.department.clone(), month.clone());
                if !out.months.contains(&key) {
                    out.months.push(key);
                }
            }
            out.members.push(MemberActual {
                member_id: p.id.clone(),
                name: p.name.clone(),
                department: p.department.clone(),
                unit_id: p.unit_id.clone(),
                unit_name: p.unit.clone(),
                left,
                months: months.into_keys().collect(),
                totals,
                owners: p.owners.clone(),
            });
        }
        out
    }
}

fn add(sum: &mut [u64; 5], n: [u64; 5]) {
    for (a, b) in sum.iter_mut().zip(n) {
        *a += b;
    }
}

/// 数の元
#[derive(Clone)]
pub enum Source {
    /// 手元の DB
    Db(PathBuf),
    /// 送られてきた集計
    Sent(Arc<Numbers>),
}

impl Source {
    /// 数の最後の日 (DB を直接読むときは無い)
    pub fn until(&self) -> Option<&str> {
        match self {
            Source::Db(_) => None,
            Source::Sent(n) => Some(&n.until),
        }
    }

    pub async fn actuals(
        &self,
        a: NaiveDate,
        b: NaiveDate,
        month_start: NaiveDate,
    ) -> anyhow::Result<Actuals> {
        match self.clone() {
            Source::Sent(n) => Ok(n.actuals(a, b, month_start)),
            Source::Db(path) => {
                tokio::task::spawn_blocking(move || {
                    read_actuals(
                        &path,
                        &a.to_string(),
                        &b.to_string(),
                        &month_start.to_string(),
                    )
                })
                .await?
            }
        }
    }

    /// `[a, b)` の、HubSpot の担当者の番号ごとの数。そろっていない日があれば `None`
    pub async fn by_owner(
        &self,
        a: NaiveDate,
        b: NaiveDate,
    ) -> anyhow::Result<Option<HashMap<String, [u64; 5]>>> {
        match self.clone() {
            Source::Sent(n) => Ok(n.by_owner(a, b)),
            Source::Db(path) => {
                tokio::task::spawn_blocking(move || {
                    read_by_owner(&path, &a.to_string(), &b.to_string())
                })
                .await?
            }
        }
    }
}

type Cached = Option<(Instant, Arc<Numbers>)>;
static CACHE: Mutex<Cached> = Mutex::new(None);

fn cached() -> Option<Arc<Numbers>> {
    // 試験は並んで走り、DB がそれぞれ違うので、覚えない
    if cfg!(test) {
        return None;
    }
    let g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    (g.as_ref().filter(|(at, _)| at.elapsed() < TTL)).map(|(_, n)| n.clone())
}

/// 数の元を決める。まだ届いていなければ `Ok(None)`、読めなければ (監査 DB につながらないときも) `Err`
pub async fn source(audit: Option<&AuditDb>) -> Result<Option<Source>, String> {
    if let Some(path) = db_path_from_env() {
        return Ok(Some(Source::Db(path)));
    }
    if let Some(n) = cached() {
        return Ok(Some(Source::Sent(n)));
    }
    let Some(audit) = audit else {
        return Err("監査 DB につながっていません".into());
    };
    let rows = blocking(audit, |t| {
        t.query("SELECT value FROM flow_settings WHERE key = ?1", &[&KEY])
    })
    .await?;
    let Some(raw) = (rows.first())
        .and_then(|r| r.get("value"))
        .and_then(|v| v.as_str())
    else {
        return Ok(None);
    };
    let n = Arc::new(
        serde_json::from_str::<Numbers>(raw).map_err(|_| "数の形を読めません".to_string())?,
    );
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), n.clone()));
    Ok(Some(Source::Sent(n)))
}

fn reply(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// `POST /api/flow/numbers`。鍵・形・日付を確かめて、前の分と入れ替える。
/// 鍵が無いときは 404、合わないときは 401、形が違うときは 400、今ある分より古い日なら 409
pub async fn post(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let expected = std::env::var(ENV_TOKEN).unwrap_or_default();
    receive(state.audit.as_ref(), expected.trim(), &headers, &body).await
}

async fn receive(
    audit: Option<&AuditDb>,
    expected: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Response {
    if expected.is_empty() {
        return reply(StatusCode::NOT_FOUND, "not_found");
    }
    if !super::heartbeat::key_matches(expected, headers) {
        return reply(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Ok(n) = serde_json::from_slice::<Numbers>(body) else {
        return reply(StatusCode::BAD_REQUEST, "形が違います");
    };
    let today = chrono::Utc::now()
        .with_timezone(&super::detect::jst())
        .date_naive();
    if let Err(why) = n.check(today) {
        return reply(StatusCode::BAD_REQUEST, why);
    }
    let Some(audit) = audit else {
        return reply(StatusCode::SERVICE_UNAVAILABLE, "保存先を読めません");
    };
    let Ok(text) = serde_json::to_string(&n) else {
        return reply(StatusCode::BAD_REQUEST, "形が違います");
    };
    let (until, people) = (n.until.clone(), n.people.len());
    let day = until.clone();
    // 今ある分のほうが新しければ入れ替えない (1 文で確かめて書く。日付の形は同じなので文字で比べられる)
    let saved = blocking(audit, move |t| {
        let now = chrono::Utc::now().to_rfc3339();
        t.execute(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by,
               updated_at = excluded.updated_at
             WHERE flow_settings.updated_by <= excluded.updated_by",
            &[&KEY, &text, &day, &now],
        )?;
        t.query("SELECT updated_by FROM flow_settings WHERE key = ?1", &[&KEY])
    })
    .await;
    match saved {
        Ok(rows) => {
            let kept = (rows.first())
                .and_then(|r| r.get("updated_by"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if kept != until {
                return reply(StatusCode::CONFLICT, "もっと新しい日の分が入っています");
            }
        }
        Err(e) => {
            tracing::warn!(reason = %e, "flow: 毎朝の数を保存できませんでした");
            return reply(StatusCode::SERVICE_UNAVAILABLE, "保存できませんでした");
        }
    }
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), Arc::new(n)));
    tracing::info!(until = %until, people, bytes = body.len(), "flow: 毎朝の数を受け取りました");
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "people": people })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers() -> Numbers {
        let person = |id: &str, owner: &str, days: Vec<(u32, u32, u32, u32, u32, u32)>| Person {
            id: id.into(),
            name: format!("見本{id}"),
            department: "fs".into(),
            unit_id: "u".into(),
            unit: "見本の班".into(),
            owners: vec![owner.into()],
            days,
            ..Person::default()
        };
        Numbers {
            version: 1,
            from: "2026-09-01".into(),
            until: "2026-11-30".into(),
            imports: ["hubspot", "zoom_phone"]
                .map(|s| (s.to_string(), "2026-08-01".into(), "2026-11-30".into()))
                .to_vec(),
            people: vec![
                person("1", "11", vec![(0, 10, 3, 1, 0, 0), (30, 20, 0, 0, 1, 1)]),
                person("2", "12", vec![]),
            ],
        }
    }

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn 期間の合計と月を出し_そろっていない日は数を出さない() {
        let n = numbers();
        let a = n.actuals(d("2026-09-01"), d("2026-12-01"), d("2027-01-01"));
        assert!(a.missing.is_empty());
        assert_eq!(a.members.len(), 1);
        assert_eq!(a.members[0].totals, [30, 3, 1, 1, 1]);
        assert_eq!(a.members[0].months, ["2026-09", "2026-10"]);
        assert_eq!(a.no_actuals["fs"], 1);
        let w = n.by_owner(d("2026-09-01"), d("2026-09-08")).unwrap();
        assert_eq!((w["11"], w["12"]), ([10, 3, 1, 0, 0], [0; 5]));
        // 送られた範囲の前と後は、0 件ではなく「そろっていない」
        assert!(n.by_owner(d("2026-08-31"), d("2026-09-08")).is_none());
        assert_eq!(
            n.missing(d("2026-11-28"), d("2026-12-03")),
            [(d("2026-12-01"), d("2026-12-02"))]
        );
    }

    #[tokio::test]
    async fn 鍵と形と日付を確かめて_新しい分だけに入れ替える() {
        let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let send = |n: &Numbers, key: &'static str| {
            let (audit, body) = (audit.clone(), serde_json::to_vec(n).unwrap());
            async move {
                let mut h = HeaderMap::new();
                h.insert("x-api-token", key.parse().unwrap());
                receive(Some(&audit), "k", &h, &body).await.status()
            }
        };
        let n = numbers();
        assert_eq!(send(&n, "x").await, StatusCode::UNAUTHORIZED);
        assert!(source(Some(&audit)).await.unwrap().is_none());
        assert_eq!(send(&n, "k").await, StatusCode::OK);
        let got = source(Some(&audit)).await.unwrap().unwrap();
        assert_eq!(got.until(), Some("2026-11-30"));
        // 古い日・先の日・空は入れ替えない
        let mut old = n.clone();
        old.until = "2026-11-29".into();
        assert_eq!(send(&old, "k").await, StatusCode::CONFLICT);
        let mut bad = n.clone();
        bad.until = "2999-01-01".into();
        assert_eq!(send(&bad, "k").await, StatusCode::BAD_REQUEST);
        bad = n.clone();
        bad.people[0].days.clear();
        assert_eq!(send(&bad, "k").await, StatusCode::BAD_REQUEST);
        let until: String = conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT updated_by FROM flow_settings WHERE key = 'daily_numbers'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(until, "2026-11-30");
        // 鍵が無ければ口は開かない
        let r = receive(Some(&audit), "", &HeaderMap::new(), b"{}").await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
    }

    /// 送る集計と、DB を直接読んだ結果が同じか (数は出さない)。
    /// `RIKUROZI_OPS_DB_PATH=... NUMBERS_JSON=... cargo test --lib 送る集計は -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "手元の DB が要る"]
    async fn 送る集計は_dbを直接読んだ結果と同じ() {
        let raw = std::fs::read_to_string(std::env::var("NUMBERS_JSON").unwrap()).unwrap();
        let n: Numbers = serde_json::from_str(&raw).unwrap();
        n.check(chrono::Utc::now().date_naive()).unwrap();
        let (sent, db) = (
            Source::Sent(Arc::new(n)),
            Source::Db(db_path_from_env().unwrap()),
        );
        for (a, b, m) in [
            ("2026-10-01", "2027-01-01", "2027-01-01"),
            ("2026-09-01", "2026-12-01", "2027-01-01"),
        ] {
            let (x, y) =
                futures::join!(sent.actuals(d(a), d(b), d(m)), db.actuals(d(a), d(b), d(m)));
            let (mut x, mut y) = (x.unwrap(), y.unwrap());
            for v in [&mut x, &mut y] {
                v.months.sort();
                v.members.iter_mut().for_each(|m| m.owners.sort());
            }
            assert_eq!(x.missing, y.missing);
            assert_eq!(x.months, y.months);
            assert_eq!(x.no_actuals, y.no_actuals);
            assert!(x.members == y.members, "人ごとの数が違います");
            println!("{a}〜{b}: {} 人が一致", x.members.len());
        }
        let (a, b) = (d("2026-12-18"), d("2026-12-25"));
        let (x, y) = futures::join!(sent.by_owner(a, b), db.by_owner(a, b));
        let (x, y) = (x.unwrap().unwrap(), y.unwrap().unwrap());
        assert!(x == y, "担当者ごとの数が違います");
        println!("1 週: {} 人が一致", x.len());
    }
}
