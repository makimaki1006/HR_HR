//! 営業KPI の日次同期: HubSpot と Zoom から材料を取る。
//!
//! HubSpot はアプリの関所 (`hubspot::gateway`) を**背景の優先度**で通る (画面の操作が先)。
//! 呼び出しは 1 本ずつ順に投げる (自分の要求で関所の待ちを長くしない)。関所が混んで断ったとき
//! (`Busy`) は 5 秒待って投げ直す。429・5xx・タイムアウトはクライアントの中で retry する。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use serde_json::{json, Value};

use super::rows::{
    kaden_stage_classes, num, text, ListDeal, Row, KADEN_BASE_CLASSES, KADEN_CLASS_ORDER,
    LIST_PIPELINES,
};
use crate::crm::talk_review::live_dials::utc_range;
use crate::crm::talk_review::zoom::{CallLog, ZoomClient, ZoomError};
use crate::hubspot::{ClientOptions, HubSpotClient, HubSpotError};

/// 関所が混んで断ったときに投げ直す回数 (5 秒おき。最大 10 分)
const BUSY_RETRIES: u32 = 120;

/// 営業KPI の同期用の HubSpot クライアント。Search の開始間隔は関所の Search の窓 (既定 3 回/秒) に合わせる。
pub fn hubspot_client(access_token: String) -> Result<HubSpotClient, HubSpotError> {
    Ok(HubSpotClient::for_production(
        access_token,
        ClientOptions {
            timeout: Duration::from_secs(60),
            max_retries: 6,
            search_min_interval: Duration::from_millis(340),
            ..ClientOptions::default()
        },
    )?
    .background())
}

/// 呼び出しの数を数えながら HubSpot を呼ぶ。
pub struct Hs<'a> {
    pub client: &'a HubSpotClient,
    pub requests: u32,
}

impl<'a> Hs<'a> {
    pub fn new(client: &'a HubSpotClient) -> Self {
        Self {
            client,
            requests: 0,
        }
    }

    async fn search(&mut self, body: &Value) -> Result<Value, HubSpotError> {
        for _ in 0..BUSY_RETRIES {
            self.requests += 1;
            match self.client.search("deals", body.clone()).await {
                Err(HubSpotError::Busy) => tokio::time::sleep(Duration::from_secs(5)).await,
                other => return other,
            }
        }
        Err(HubSpotError::Busy)
    }

    /// `limit=1` で `total` だけ読む (Python `_count_one`)
    pub async fn count(&mut self, filters: Value) -> Result<i64, HubSpotError> {
        let body = json!({"filterGroups": [{"filters": filters}], "limit": 1});
        let j = self.search(&body).await?;
        let out = crate::flow::practice::exclude::in_total(self.client, &body).await;
        j.get("total")
            .and_then(Value::as_i64)
            .map(|n| (n - out as i64).max(0))
            .ok_or_else(|| HubSpotError::Decode("count without total".into()))
    }

    /// アポ前パイプライン (default) のステージ ID を表示順で
    pub async fn default_stage_ids(&mut self) -> Result<Vec<String>, HubSpotError> {
        self.requests += 1;
        let j = self.client.deal_pipelines().await?;
        let pipe = j
            .get("results")
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|p| id_text(p.get("id")).as_deref() == Some("default"))
            })
            .ok_or_else(|| HubSpotError::Decode("default pipeline not found".into()))?;
        let mut v: Vec<(i64, String)> = pipe
            .get("stages")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("pipeline without stages".into()))?
            .iter()
            .filter_map(|s| {
                let id = id_text(s.get("id"))?;
                let order = s
                    .get("displayOrder")
                    .and_then(|o| o.as_i64().or_else(|| o.as_str()?.parse().ok()))
                    .unwrap_or(0);
                Some((order, id))
            })
            .collect();
        v.sort_by_key(|x| x.0);
        Ok(v.into_iter().map(|(_, id)| id).collect())
    }

    /// 全担当者の (id, メール, 在籍か)。退職者は archived=true でしか返らない。在籍が勝つ。
    pub async fn owners(&mut self) -> Result<Vec<(String, String, bool)>, HubSpotError> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for archived in [false, true] {
            let mut after: Option<String> = None;
            loop {
                self.requests += 1;
                let j = self.client.owners_page(archived, after.as_deref()).await?;
                let results = j
                    .get("results")
                    .and_then(Value::as_array)
                    .ok_or_else(|| HubSpotError::Decode("owners without results".into()))?;
                for o in results {
                    if let Some(id) = id_text(o.get("id")) {
                        if seen.insert(id.clone()) {
                            let email = o
                                .get("email")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_lowercase();
                            out.push((id, email, !archived));
                        }
                    }
                }
                match id_text(j.pointer("/paging/next/after")) {
                    Some(a) if !results.is_empty() => after = Some(a),
                    _ => break,
                }
            }
        }
        Ok(out)
    }

    /// リスト (LIST_PIPELINES) の取引を全件取る (Python `fetch_list_deals`)。
    /// hs_object_id の昇順で取り、9,800 件ごとに最後の ID の次から問い合わせ直す (1 万件の上限を越えるため)。
    /// 担当者名は「人の名前か」だけにして持つ。
    pub async fn list_deals(&mut self) -> Result<Vec<ListDeal>, HubSpotError> {
        let pipes: Vec<&str> = LIST_PIPELINES.iter().map(|(_, p)| *p).collect();
        let mut out: Vec<ListDeal> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut cur: i64 = 0;
        loop {
            let mut after: Option<String> = None;
            let mut got = 0usize;
            let mut last_id: Option<i64> = None;
            let restart = loop {
                let mut body = json!({
                    "filterGroups": [{"filters": [
                        {"propertyName": "pipeline", "operator": "IN", "values": pipes},
                        {"propertyName": "hs_object_id", "operator": "GTE", "value": cur.to_string()},
                    ]}],
                    "properties": ["pipeline", "hubspot_owner_id", "kigyouzentaininzuu", "tanntousya"],
                    "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
                    "limit": 200,
                });
                if let Some(a) = &after {
                    body["after"] = json!(a);
                }
                let j = self.search(&body).await?;
                let results = j
                    .get("results")
                    .and_then(Value::as_array)
                    .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
                for r in results {
                    let Some(id) = id_text(r.get("id")) else {
                        continue;
                    };
                    last_id = id.parse().ok().or(last_id);
                    if crate::flow::practice::exclude::is_out(&id) || !seen.insert(id) {
                        continue;
                    }
                    let p = |k: &str| {
                        r.pointer(&format!("/properties/{k}"))
                            .and_then(Value::as_str)
                    };
                    out.push(ListDeal {
                        pipeline: p("pipeline").unwrap_or("").to_string(),
                        owner: p("hubspot_owner_id").unwrap_or("").to_string(),
                        headcount: p("kigyouzentaininzuu").map(String::from),
                        real_name: super::rows::is_real_name(p("tanntousya").unwrap_or("")),
                    });
                }
                got += results.len();
                match id_text(j.pointer("/paging/next/after")) {
                    None => break false,
                    Some(_) if results.is_empty() => {
                        return Err(HubSpotError::Decode("empty page with next cursor".into()))
                    }
                    Some(a) => {
                        if got >= 9800 {
                            break true;
                        }
                        after = Some(a);
                    }
                }
            };
            if !restart {
                return Ok(out);
            }
            cur = last_id.ok_or_else(|| HubSpotError::Decode("no id to continue from".into()))? + 1;
        }
    }
}

fn id_text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn pipe_filter() -> Value {
    json!({"propertyName": "pipeline", "operator": "EQ", "value": "default"})
}

fn owner_filter(owner: &str) -> Value {
    if owner.is_empty() {
        json!({"propertyName": "hubspot_owner_id", "operator": "NOT_HAS_PROPERTY"})
    } else {
        json!({"propertyName": "hubspot_owner_id", "operator": "EQ", "value": owner})
    }
}

fn stage_filter(stages: &[String]) -> Value {
    json!({"propertyName": "dealstage", "operator": "IN", "values": stages})
}

/// 架電リストの内訳を担当者ごとに数える (Python `kaden_by_owner_rows`)。
/// `owners` は (id, 在籍か) の全担当者、`prev` は前回のシートに載っていた担当者。
/// 戻り値: (行 `[ownerId, 分類, 件数]`, 今回数えなかった担当者の人数)。
pub async fn kaden_by_owner_rows(
    hs: &mut Hs<'_>,
    stage_ids: &[String],
    owners: &[(String, bool)],
    prev: &BTreeSet<String>,
    full_scan: bool,
) -> Result<(Vec<Row>, usize), HubSpotError> {
    let by_class = kaden_stage_classes(stage_ids);
    let base: Vec<String> = KADEN_BASE_CLASSES
        .iter()
        .flat_map(|c| by_class[c].clone())
        .collect();
    let candidates: Vec<String> = if full_scan || prev.is_empty() {
        owners
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    } else {
        owners
            .iter()
            .filter(|(_, active)| *active)
            .map(|(id, _)| id.clone())
            .chain(prev.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let mut have = Vec::new();
    for oid in &candidates {
        if hs
            .count(json!([
                pipe_filter(),
                owner_filter(oid),
                stage_filter(&base)
            ]))
            .await?
            > 0
        {
            have.push(oid.clone());
        }
    }
    have.push(String::new());
    let mut rows = Vec::new();
    for oid in &have {
        for cls in KADEN_CLASS_ORDER {
            let stages = &by_class[cls];
            if stages.is_empty() {
                continue;
            }
            let n = hs
                .count(json!([
                    pipe_filter(),
                    owner_filter(oid),
                    stage_filter(stages)
                ]))
                .await?;
            if n != 0 || cls != "対象外" {
                rows.push(vec![text(oid.as_str()), text(cls), num(n)]);
            }
        }
    }
    Ok((rows, owners.len().saturating_sub(candidates.len())))
}

/// 全件取りの件数と、件数だけの問い合わせの差。リストごと (Python `list_stock_gap`)。
pub async fn list_stock_gap(
    hs: &mut Hs<'_>,
    deals: &[ListDeal],
) -> Result<Vec<(String, i64)>, HubSpotError> {
    let mut out = Vec::new();
    for (name, pipe) in LIST_PIPELINES {
        let total = hs
            .count(json!([{"propertyName": "pipeline", "operator": "EQ", "value": pipe}]))
            .await?;
        let have = deals.iter().filter(|d| d.pipeline == pipe).count() as i64;
        out.push((name.to_string(), total - have));
    }
    Ok(out)
}

// ---------------------------------------------------------------- Zoom

/// 1 人ぶんの (発信, 架電数, 5 分超)
pub type DayCounts = HashMap<String, (i64, i64, i64)>;

/// JST の `day` の発信を Zoom ユーザーごとに数える (Python `fetch_outbound_by_user`)。
/// 発信だけ・`id`/`call_id` で重複除外・JST の日に入るもの・`user_id` 必須。架電数は `Auto Recorded`、
/// 5 分超は `duration` が 300 秒を超えるもの。
pub fn count_by_user(logs: &[CallLog], day: NaiveDate) -> DayCounts {
    let start = day.and_hms_opt(0, 0, 0).expect("0 時").and_utc() - ChronoDuration::hours(9);
    let end = start + ChronoDuration::days(1);
    let mut seen = BTreeSet::new();
    let mut out: DayCounts = HashMap::new();
    for log in logs {
        if log.direction.as_deref() != Some("outbound") {
            continue;
        }
        let Some(id) = log
            .id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| log.call_id.as_deref().filter(|s| !s.is_empty()))
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let at = log
            .date_time
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(log.start_time.as_deref())
            .unwrap_or("");
        let Ok(when) = DateTime::parse_from_rfc3339(&at.replace('Z', "+00:00")) else {
            continue;
        };
        let when = when.with_timezone(&Utc);
        if when < start || when >= end {
            continue;
        }
        let Some(uid) = log.user_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let e = out.entry(uid.to_string()).or_insert((0, 0, 0));
        e.0 += 1;
        if log.result.as_deref() == Some("Auto Recorded") {
            e.1 += 1;
        }
        if log.duration_ms.unwrap_or(0) > 300_000 {
            e.2 += 1;
        }
    }
    out
}

fn retryable(e: &ZoomError) -> bool {
    matches!(e, ZoomError::Transient(_))
}

/// Zoom の呼び出しを、一時的な失敗のとき 1・2・4・8・16 秒あけて 6 回まで (Python `_zoom_get`)
async fn zoom_retry<T, F, Fut>(f: F) -> Result<T, ZoomError>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, ZoomError>>,
{
    let mut wait = 1;
    for attempt in 0..6 {
        match f().await {
            Err(e) if retryable(&e) && attempt < 5 => {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                wait *= 2;
            }
            other => return other,
        }
    }
    Err(ZoomError::Transient("retry".into()))
}

/// 架電日次の行 `[日付, ownerId, Zoomメール, 部署, 発信, 架電数, 5分超]` (Python `sync_kaden`)。
/// `email_owner` は HubSpot のメール → ownerId (在籍が勝つ)。日 × 架電数の多い順。
/// 戻り値の 2 つめは日ごとの (発信, 架電数, 人数) の合計 (ログ用)。
pub async fn kaden_rows(
    zoom: &ZoomClient,
    days: &[NaiveDate],
    email_owner: &HashMap<String, String>,
) -> Result<(Vec<Row>, Vec<(NaiveDate, i64, i64, usize)>), ZoomError> {
    let users = zoom_retry(|| zoom.active_users_with_dept()).await?;
    let mut rows: Vec<(String, i64, Row)> = Vec::new();
    let mut summary = Vec::new();
    for &day in days {
        let (from, to) = utc_range(day);
        let logs = zoom_retry(|| zoom.call_log_pages(&from, &to)).await?;
        let per_user = count_by_user(&logs, day);
        drop(logs);
        let (mut calls, mut conn) = (0, 0);
        let d = day.format("%Y-%m-%d").to_string();
        for (uid, (c, k, l)) in &per_user {
            calls += c;
            conn += k;
            let (email, dept) = users.get(uid).cloned().unwrap_or_default();
            let owner = email_owner.get(&email).cloned().unwrap_or_default();
            rows.push((
                d.clone(),
                *k,
                vec![
                    text(d.as_str()),
                    text(owner),
                    text(email),
                    text(dept),
                    num(*c),
                    num(*k),
                    num(*l),
                ],
            ));
        }
        summary.push((day, calls, conn, per_user.len()));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    Ok((rows.into_iter().map(|(_, _, r)| r).collect(), summary))
}

/// メール → ownerId。在籍を先に入れる (Python `owner_email_map`)
pub fn email_owner_map(owners: &[(String, String, bool)]) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for active in [true, false] {
        for (id, email, a) in owners {
            if *a == active && !email.is_empty() {
                m.entry(email.clone()).or_insert_with(|| id.clone());
            }
        }
    }
    m
}

/// 名簿 (別のスプレッドシート) の行から ownerId → (氏名, チーム)。列は見出しの前方一致 (Python `read_roster`)。
pub fn roster_from_values(vals: &[Vec<String>]) -> BTreeMap<String, (String, String)> {
    let Some(head) = vals.first() else {
        return BTreeMap::new();
    };
    let head: Vec<String> = head
        .iter()
        .map(|h| h.replace('\n', "").trim().to_string())
        .collect();
    let col = |prefix: &str| head.iter().position(|h| h.starts_with(prefix));
    let (ok, id, name, team) = (
        col("有効"),
        col("HubSpot ID"),
        col("氏名"),
        col("所属チームを選択"),
    );
    let cell = |row: &Vec<String>, i: Option<usize>| -> String {
        i.and_then(|i| row.get(i))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let mut out = BTreeMap::new();
    for row in &vals[1..] {
        if cell(row, ok).to_uppercase() != "TRUE" {
            continue;
        }
        let oid = cell(row, id);
        if oid.is_empty() {
            continue;
        }
        let n = cell(row, name);
        let t = cell(row, team);
        out.insert(
            oid.clone(),
            (
                if n.is_empty() { oid } else { n },
                if t.is_empty() {
                    "チーム未設定".to_string()
                } else {
                    t
                },
            ),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(id: &str, at: &str, uid: &str, result: &str, dur: i64) -> CallLog {
        CallLog {
            id: Some(id.into()),
            direction: Some("outbound".into()),
            result: Some(result.into()),
            date_time: Some(at.into()),
            user_id: Some(uid.into()),
            duration_ms: Some(dur * 1000),
            ..CallLog::default()
        }
    }

    #[test]
    fn 架電は_jst_の日で切り_重複を除き_つながった件数と5分超を数える() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let logs = vec![
            log("1", "2026-12-21T15:00:00Z", "u", "Auto Recorded", 301), // JST 12/22 0:00
            log("1", "2026-12-21T15:00:00Z", "u", "Auto Recorded", 301), // 重複
            log("2", "2026-12-22T14:59:59Z", "u", "Call connected", 10),
            log("3", "2026-12-21T14:59:59Z", "u", "Auto Recorded", 10), // 前の日
            log("4", "2026-12-22T01:00:00Z", "v", "Auto Recorded", 300), // ちょうど 300 秒は数えない
        ];
        let got = count_by_user(&logs, day);
        assert_eq!(got["u"], (2, 1, 1));
        assert_eq!(got["v"], (1, 1, 0));
    }

    #[test]
    fn 名簿は有効な行だけを見出しの前方一致で読む() {
        let vals = vec![
            vec![
                "有効".into(),
                "HubSpot ID\n(数字)".into(),
                "氏名".into(),
                "所属チームを選択して".into(),
            ],
            vec!["TRUE".into(), "11".into(), "山田".into(), "Aチーム".into()],
            vec!["FALSE".into(), "12".into(), "佐藤".into(), "Aチーム".into()],
            vec!["true".into(), "13".into(), "".into(), "".into()],
        ];
        let r = roster_from_values(&vals);
        assert_eq!(r.len(), 2);
        assert_eq!(r["11"], ("山田".into(), "Aチーム".into()));
        assert_eq!(r["13"], ("13".into(), "チーム未設定".into()));
    }
}
