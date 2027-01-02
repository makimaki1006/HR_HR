//! 台帳に 1 回積む (非公開リポジトリの `collect_snapshot.py` の `main` の写し)。
//!
//! HubSpot は読み取りだけ (関所の背景の優先度)。台帳の Turso (Actions と同じ DB) へは差分の行と `_meta` の 1 行だけを書く。

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};

use super::ledger::{self, LedgerRow, Scope, HS_PROPS, RUN_BUDGET_ROWS, TABLE};
use super::stages::{self, PIPELINE_NOUHIN};
use crate::db::turso_http::{ToSqlTurso, TursoDb};
use crate::hubspot::{HubSpotClient, HubSpotError};

/// 関所が混んで断ったときに投げ直す回数 (5 秒おき。最大 10 分)
const BUSY_RETRIES: u32 = 120;

pub fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("+09:00")
}

pub fn now_jst() -> DateTime<FixedOffset> {
    Utc::now().with_timezone(&jst())
}

#[derive(Debug)]
pub enum RunError {
    HubSpot(HubSpotError),
    Turso(String),
    Stopped(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HubSpot(e) => write!(f, "HubSpot: {e}"),
            Self::Turso(e) => write!(f, "台帳: {e}"),
            Self::Stopped(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for RunError {}

impl From<HubSpotError> for RunError {
    fn from(e: HubSpotError) -> Self {
        Self::HubSpot(e)
    }
}

impl RunError {
    /// 画面に出す短い言い方
    pub fn label(&self) -> String {
        match self {
            Self::HubSpot(_) => "HubSpot から取引を読めませんでした".into(),
            Self::Turso(_) => "台帳に読み書きできませんでした".into(),
            Self::Stopped(why) => why.clone(),
        }
    }
}

pub struct Options {
    pub live: bool,
    pub scope: Scope,
    /// snapshot_date (既定は日本時間の今日)。書くときは今日だけ
    pub date: Option<String>,
    /// 稼働中だけを見る回で、1 回に書く行の上限 (全件の回は `RUN_BUDGET_ROWS`)
    pub max_rows: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct Outcome {
    pub snapshot_date: String,
    pub deals: usize,
    pub scope: String,
    /// 書いた (dry なら書くはずだった) 行
    pub rows: usize,
    pub stat: BTreeMap<String, usize>,
    pub changed_fields: BTreeMap<String, usize>,
    pub warnings: Vec<String>,
    /// 前回の実行からの時間
    pub since_last_run_h: Option<f64>,
    pub written: bool,
    pub ledger_rows_after: Option<i64>,
    pub hubspot_requests: u32,
    pub took_secs: u64,
    #[serde(skip)]
    pub planned: Vec<LedgerRow>,
}

async fn search(
    hs: &HubSpotClient,
    body: &Value,
    requests: &mut u32,
) -> Result<Value, HubSpotError> {
    for _ in 0..BUSY_RETRIES {
        *requests += 1;
        match hs.search("deals", body.clone()).await {
            Err(HubSpotError::Busy) => tokio::time::sleep(Duration::from_secs(5)).await,
            other => return other,
        }
    }
    Err(HubSpotError::Busy)
}

/// 納品管理パイプラインの取引を全部 (ID の昇順)。取った数が total と違えば止める
/// (欠けたまま積むと「その日は動かなかった」と読めてしまうため)。
pub async fn fetch_deals(
    hs: &HubSpotClient,
    requests: &mut u32,
) -> Result<Vec<(String, serde_json::Map<String, Value>)>, RunError> {
    let fg = json!([{"filters": [{"propertyName": "pipeline", "operator": "EQ", "value": PIPELINE_NOUHIN}]}]);
    let total = search(hs, &json!({"filterGroups": fg, "limit": 1}), requests)
        .await?
        .get("total")
        .and_then(Value::as_u64)
        .ok_or_else(|| HubSpotError::Decode("search without total".into()))?
        as usize;
    if total > 9_800 {
        return Err(RunError::Stopped(format!(
            "取引が {total} 件あり、1 回の検索で取り切れません (読み方を直す)"
        )));
    }
    let mut out: Vec<(String, serde_json::Map<String, Value>)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut after: Option<String> = None;
    loop {
        let mut body = json!({
            "filterGroups": fg,
            "properties": HS_PROPS,
            "limit": 200,
            "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let j = search(hs, &body, requests).await?;
        let results = j
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        for o in results {
            let id = match o.get("id") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => continue,
            };
            if seen.insert(id.clone()) {
                let props = o
                    .get("properties")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                out.push((id, props));
            }
        }
        match j.pointer("/paging/next/after") {
            Some(Value::String(a)) if !results.is_empty() => after = Some(a.clone()),
            Some(Value::Number(n)) if !results.is_empty() => after = Some(n.to_string()),
            _ => break,
        }
    }
    if out.len() != total {
        return Err(RunError::Stopped(format!(
            "取引を取り切れませんでした ({}/{total} 件)。欠けたまま記録しないよう止めます",
            out.len()
        )));
    }
    // 総数と照らした後に外す (先に外すと「取り切れない」と読む)
    out.retain(|(id, _)| !crate::flow::practice::exclude::is_out(id));
    Ok(out)
}

/// ステージの増減を確かめる (止めない)
async fn stage_warnings(hs: &HubSpotClient, requests: &mut u32) -> Vec<String> {
    *requests += 1;
    let j = match hs.deal_pipelines().await {
        Ok(j) => j,
        Err(e) => {
            return vec![format!(
                "ステージの一覧を読めませんでした (分類は続けます): {e}"
            )]
        }
    };
    let Some(p) = j.get("results").and_then(Value::as_array).and_then(|a| {
        a.iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(PIPELINE_NOUHIN))
    }) else {
        return vec!["納品管理パイプラインが一覧にありません (分類は続けます)".into()];
    };
    let labels: Vec<(String, String)> = p
        .get("stages")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    Some((
                        s.get("id")?.as_str()?.to_string(),
                        s.get("label")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    stages::check_labels(&labels)
}

/// Turso の台帳 (blocking のクライアント。呼ぶ側が `spawn_blocking` で包む)
pub struct Ledger {
    db: TursoDb,
}

fn row_map(r: HashMap<String, Value>) -> serde_json::Map<String, Value> {
    r.into_iter().collect()
}

impl Ledger {
    pub fn connect(url: &str, token: &str) -> Result<Self, String> {
        Ok(Self {
            db: TursoDb::new(url, token)?,
        })
    }

    fn scalar(&self, sql: &str, params: &[&dyn ToSqlTurso]) -> Result<Option<Value>, String> {
        Ok(self
            .db
            .query(sql, params)?
            .into_iter()
            .next()
            .and_then(|r| r.into_values().next()))
    }

    fn count(&self, sql: &str, params: &[&dyn ToSqlTurso]) -> Result<i64, String> {
        Ok(self
            .scalar(sql, params)?
            .and_then(|v| v.as_i64())
            .unwrap_or(0))
    }

    /// 前回うまくいった実行の時刻 (`_meta.updated_at`、UTC)。表が無い・行が無いなら None
    pub fn last_run_at(&self) -> Result<Option<DateTime<Utc>>, String> {
        let has_meta = self.count(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='_meta'",
            &[],
        )? > 0;
        if !has_meta {
            return Ok(None);
        }
        let v = self.scalar(
            "SELECT updated_at FROM \"_meta\" WHERE table_name = ?",
            &[&TABLE],
        )?;
        Ok(v.as_ref()
            .and_then(Value::as_str)
            .and_then(|s| NaiveDateTime::parse_from_str(s.get(..19)?, "%Y-%m-%dT%H:%M:%S").ok())
            .map(|t| t.and_utc()))
    }

    fn table_exists(&self) -> Result<bool, String> {
        Ok(self.count(
            &format!("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='{TABLE}'"),
            &[],
        )? > 0)
    }

    fn load_latest(&self) -> Result<HashMap<String, serde_json::Map<String, Value>>, String> {
        Ok(self
            .db
            .query(&ledger::latest_sql(), &[])?
            .into_iter()
            .map(row_map)
            .filter_map(|m| {
                let id = ledger::text(m.get("deal_id"))?;
                Some((id, m))
            })
            .collect())
    }

    fn total(&self) -> Result<i64, String> {
        self.count(&format!("SELECT COUNT(*) FROM \"{TABLE}\""), &[])
    }

    fn ensure(&self) -> Result<(), String> {
        for s in ledger::ddl() {
            self.db.execute(&s, &[])?;
        }
        Ok(())
    }

    fn upsert_meta(&self, count: i64, run_id: &str) -> Result<(), String> {
        let at = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let src = format!("hubspot:deals:{PIPELINE_NOUHIN}");
        self.db.execute(
            "INSERT INTO \"_meta\" (table_name, updated_at, row_count, source_csv, run_id) \
             VALUES (?,?,?,?,?) ON CONFLICT(table_name) DO UPDATE SET \
             updated_at=excluded.updated_at, row_count=excluded.row_count, \
             source_csv=excluded.source_csv, run_id=excluded.run_id",
            &[&TABLE, &at, &count, &src, &run_id],
        )
    }

    /// 今回書いた取引が、その日の分に入っているか (書いた行数で数えない。同じ日の 2 回目でも食い違わない)
    fn found(&self, date: &str, ids: &[String]) -> Result<usize, String> {
        let mut n = 0usize;
        for chunk in ids.chunks(500) {
            let ph = vec!["?"; chunk.len()].join(",");
            let mut params: Vec<&dyn ToSqlTurso> = vec![&date];
            for id in chunk {
                params.push(id);
            }
            n += self.count(
                &format!(
                    "SELECT COUNT(*) FROM \"{TABLE}\" WHERE snapshot_date = ? AND deal_id IN ({ph})"
                ),
                &params,
            )? as usize;
        }
        Ok(n)
    }
}

/// 台帳の読み取り (前回の時刻・表の有無・最新の行)
struct Before {
    last_run: Option<DateTime<Utc>>,
    latest: HashMap<String, serde_json::Map<String, Value>>,
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, RunError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| RunError::Turso(e.to_string()))?
        .map_err(RunError::Turso)
}

/// 1 回積む
pub async fn run(
    hs: &HubSpotClient,
    url: &str,
    token: &str,
    opts: &Options,
) -> Result<Outcome, RunError> {
    let started = Instant::now();
    let now = now_jst();
    let mut out = Outcome {
        snapshot_date: opts
            .date
            .clone()
            .unwrap_or_else(|| now.format("%Y-%m-%d").to_string()),
        ..Outcome::default()
    };
    let mut requests = 0u32;
    out.warnings = stage_warnings(hs, &mut requests).await;
    let today = now.format("%Y-%m-%d").to_string();
    if opts.live && out.snapshot_date != today {
        return Err(RunError::Stopped(format!(
            "書けるのは今日 ({today}) の日付だけです。過去の日付の行を今の値で上書きしないよう止めます"
        )));
    }
    let deals = fetch_deals(hs, &mut requests).await?;
    out.deals = deals.len();
    out.hubspot_requests = requests;
    if deals.is_empty() {
        return Err(RunError::Stopped(
            "HubSpot が取引を 0 件と返しました。書かずに止めます".into(),
        ));
    }

    let (u, t) = (url.to_string(), token.to_string());
    let (ledger, before) = blocking(move || {
        let l = Ledger::connect(&u, &t)?;
        let last_run = l.last_run_at()?;
        let latest = if l.table_exists()? {
            l.load_latest()?
        } else {
            HashMap::new()
        };
        Ok((l, Before { last_run, latest }))
    })
    .await?;
    out.since_last_run_h = before
        .last_run
        .map(|t| (Utc::now() - t).num_seconds() as f64 / 3600.0);

    // 稼働中の取引が前回の記録より大きく減っていたら、HubSpot の返し方を疑って止める
    let prev_active = before
        .latest
        .values()
        .filter(|m| m.get("stage_group").and_then(Value::as_str) == Some(stages::KIND_WRITABLE))
        .count();
    let now_active = deals
        .iter()
        .filter(|(_, p)| {
            stages::classify(p.get("dealstage").and_then(Value::as_str).unwrap_or(""))
                == stages::KIND_WRITABLE
        })
        .count();
    if prev_active >= 20 && now_active * 10 < prev_active * 8 {
        return Err(RunError::Stopped(format!(
            "稼働中の取引が、台帳の {prev_active} 件から {now_active} 件に減っています。書かずに止めます"
        )));
    }
    // 台帳が空なら初回として全件 (基準点)
    let scope = if before.latest.is_empty() {
        Scope::All
    } else {
        opts.scope
    };
    out.scope = match scope {
        Scope::All => "all",
        Scope::Writable => "writable",
    }
    .into();
    let captured = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let (rows, stat) =
        ledger::build_rows(&deals, &before.latest, &out.snapshot_date, scope, &captured);
    // 変わった項目の数
    for r in &rows {
        if let Some(p) = before.latest.get(&r.deal_id) {
            let prev = ledger::normalize(p);
            for (i, f) in ledger::VALUE_FIELDS.iter().enumerate() {
                if prev[i] != r.values[i] {
                    *out.changed_fields.entry((*f).to_string()).or_default() += 1;
                }
            }
        }
    }
    out.stat = stat;
    out.rows = rows.len();
    let limit = if scope == Scope::All {
        RUN_BUDGET_ROWS
    } else {
        opts.max_rows.min(RUN_BUDGET_ROWS)
    };
    if rows.len() > limit {
        return Err(RunError::Stopped(format!(
            "記録する行が {} 行あり、上限 {limit} 行を超えます (ふだんは 0〜150 行。取り違えを疑って書きません)",
            rows.len()
        )));
    }
    if !opts.live {
        out.planned = rows;
        out.took_secs = started.elapsed().as_secs();
        return Ok(out);
    }

    // 読んでいる間に日付が変わったら、前の日の日付で今の値を書かない
    if now_jst().format("%Y-%m-%d").to_string() != out.snapshot_date {
        return Err(RunError::Stopped(
            "読んでいる間に日付が変わりました。書かずに止めます".into(),
        ));
    }
    let date = out.snapshot_date.clone();
    let run_id = now.format("%Y%m%d_%H%M%S").to_string();
    let after = blocking(move || {
        if rows.is_empty() {
            // 1 行も書かない日も、走った印は残す (止まっているのと見分けるため)
            ledger.ensure()?;
            let total = if ledger.table_exists()? {
                ledger.total()?
            } else {
                0
            };
            ledger.upsert_meta(total, &run_id)?;
            return Ok(total);
        }
        ledger.ensure()?;
        for s in ledger::insert_statements(&rows) {
            ledger.db.execute(&s, &[])?;
        }
        let ids: Vec<String> = rows.iter().map(|r| r.deal_id.clone()).collect();
        let found = ledger.found(&date, &ids)?;
        if found != ids.len() {
            // 走った印を残さない (画面で止まりとして見える)
            return Err(format!(
                "書いたはずの行が台帳に {found}/{} 行しかありません",
                ids.len()
            ));
        }
        let total = ledger.total()?;
        ledger.upsert_meta(total, &run_id)?;
        Ok(total)
    })
    .await?;
    out.written = true;
    out.ledger_rows_after = Some(after);
    out.took_secs = started.elapsed().as_secs();
    Ok(out)
}

/// 台帳のその日の行を、そのまま入れ直せる SQL (`INSERT OR REPLACE`) にする (書く前の控え)。
/// 戻すときは、その日の行を消してからこの SQL を流す。
pub async fn backup_sql(url: &str, token: &str, date: &str) -> Result<(usize, String), RunError> {
    let (u, t, d) = (url.to_string(), token.to_string(), date.to_string());
    blocking(move || {
        let l = Ledger::connect(&u, &t)?;
        if !l.table_exists()? {
            return Ok((0, String::new()));
        }
        let cols: Vec<String> = ledger::columns()
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect();
        let rows: Vec<LedgerRow> =
            l.db.query(
                &format!(
                    "SELECT {} FROM \"{TABLE}\" WHERE snapshot_date = ? ORDER BY deal_id",
                    cols.join(", ")
                ),
                &[&d],
            )?
            .into_iter()
            .map(row_map)
            .map(|m| LedgerRow {
                snapshot_date: ledger::text(m.get("snapshot_date")).unwrap_or_default(),
                deal_id: ledger::text(m.get("deal_id")).unwrap_or_default(),
                values: ledger::normalize(&m),
                captured_at: ledger::text(m.get("captured_at")).unwrap_or_default(),
            })
            .collect();
        let sql: Vec<String> = ledger::insert_statements(&rows)
            .into_iter()
            .map(|s| format!("{s};"))
            .collect();
        Ok((rows.len(), sql.join("\n")))
    })
    .await
}

/// 前回うまくいった実行の時刻だけを読む (画面の知らせ用)
pub async fn read_last_run(url: &str, token: &str) -> Result<Option<DateTime<Utc>>, RunError> {
    let (u, t) = (url.to_string(), token.to_string());
    blocking(move || Ledger::connect(&u, &t)?.last_run_at()).await
}
