//! Zoom の録画の台帳 (`meeting_digest/meetings.jsonl`) を最新にする。
//!
//! Python の `fill_from_sheet.zoom_fetch` と `meeting_digest/fetch.py` (list_users / list_recordings /
//! process_one / classify) と同じ。読むだけ (Zoom の GET)。
//!
//! Python と違うところ: 文字起こし (VTT) と Zoom の要約は落とさない (内容を読む段は C6)。
//! その欄は前の台帳の値をそのまま持ち、無ければ空にする。

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use futures::StreamExt;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::crm::talk_review::zoom::{ZoomClient, ZoomError};

/// 件名の頭が【定期 / 【初回 (Python の `TOPIC_PREFIX_RE`)
pub static TOPIC_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[【\[]\s*(?:定期|初回)").expect("regex"));
static INTERNAL_TOPIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)ロープレ|ロールプレイ|パーソナルミーティング|1on1|1 on 1|面談|定例会議|全体会|朝礼|研修|勉強会|引継ぎ|引き継ぎ|MTG練習",
    )
    .expect("regex")
});

const MIN_MINUTES_EXTERNAL: i64 = 15;
const NOSHOW_MAX_MINUTES: i64 = 15;
/// 1 晩に参加者を読む録画の上限 (Python の `CONSULTING_ZOOM_FETCH_LIMIT` の既定)
const FETCH_LIMIT: usize = 2000;

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("jst")
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Zoom の UTC の時刻を日本時間の `YYYY-MM-DD HH:MM` に。読めなければ元の文字 (Python の `to_jst`)
pub fn to_jst(iso: &str) -> String {
    let t = iso.replace('Z', "+00:00");
    match DateTime::parse_from_rfc3339(&t) {
        Ok(d) => d.with_timezone(&jst()).format("%Y-%m-%d %H:%M").to_string(),
        Err(_) => iso.to_string(),
    }
}

/// Zoom の UUID の符号化 (`/` で始まる・`//` や `+` を含むときは二重に)
pub fn encode_uuid(u: &str) -> String {
    let once = urlencoding::encode(u).into_owned();
    if u.starts_with('/') || u.contains("//") || u.contains('+') {
        urlencoding::encode(&once).into_owned()
    } else {
        once
    }
}

/// `sha1(uuid)` の先頭 20 桁 (Python の `uuid_key`)
pub fn uuid_key(u: &str) -> String {
    let h = sha1(u.as_bytes());
    h.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        .chars()
        .take(20)
        .collect()
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for (i, c) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// MTG の種別 (Python の `_common.classify`)。(種別, 理由, 社外の人数, 社内の人数)
pub fn classify(topic: &str, duration: i64, participants: &[Value]) -> (String, String, i64, i64) {
    let has_mail = |p: &Value| !s(p, "email").is_empty();
    let n_guest = participants.iter().filter(|p| !has_mail(p)).count() as i64;
    let n_internal = participants.iter().filter(|p| has_mail(p)).count() as i64;
    let n_total = participants.len() as i64;
    if n_guest > 0 && duration >= MIN_MINUTES_EXTERNAL {
        return (
            "社外商談".into(),
            format!("社外ゲスト{n_guest}名/{duration}分"),
            n_guest,
            n_internal,
        );
    }
    if n_guest > 0 {
        return (
            "社外(短時間)".into(),
            format!("社外ゲスト{n_guest}名だが{duration}分"),
            n_guest,
            n_internal,
        );
    }
    if n_total <= 1 && duration < NOSHOW_MAX_MINUTES {
        return (
            "不成立".into(),
            format!("参加者{n_total}名/{duration}分(相手不在の可能性)"),
            n_guest,
            n_internal,
        );
    }
    if INTERNAL_TOPIC.is_match(topic) {
        return (
            "社内MTG".into(),
            "全員社内+トピック語彙".into(),
            0,
            n_internal,
        );
    }
    if n_total == 0 {
        return ("不明".into(), "参加者情報が取得できず".into(), 0, 0);
    }
    (
        "社内MTG".into(),
        format!("全員社内({n_internal}名)"),
        0,
        n_internal,
    )
}

/// 数える Zoom の GET。429・5xx・通信の失敗は間を空けて 4 回まで (Python の `zget`)
pub struct Z<'a> {
    pub zoom: &'a ZoomClient,
    pub requests: std::sync::atomic::AtomicU32,
}

impl Z<'_> {
    pub async fn get(&self, path: &str) -> Result<(u16, Value), ZoomError> {
        let mut last = None;
        for i in 0..4u32 {
            self.requests
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            match self.zoom.get_v2(path).await {
                Ok(r) => return Ok(r),
                Err(e) => {
                    last = Some(e);
                    tokio::time::sleep(Duration::from_secs(2u64.pow(i))).await;
                }
            }
        }
        Err(last.unwrap_or_else(|| ZoomError::Transient("zoom".into())))
    }
}

fn token_param(v: &Value) -> Option<String> {
    v.get("next_page_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(|t| urlencoding::encode(t).into_owned())
}

/// 台帳の段の失敗
#[derive(Debug)]
pub enum LedgerError {
    Zoom(ZoomError),
    /// 設定・応答の形がおかしいので止める
    Stop(String),
}

impl From<ZoomError> for LedgerError {
    fn from(e: ZoomError) -> Self {
        Self::Zoom(e)
    }
}

/// 利用者の一覧を読む上限のページ数。届いたら途中で切れたとみなして止める
const USER_PAGES: usize = 100;

/// 有効なユーザーのうち、部署が `depts` のどれか (Python の `list_users`)。
/// Python は 1 つの部署名を中で 2 つの名前に広げる。Rust は設定に書いた名前だけを使うので、
/// 書き漏れを見つけるために次のときは止める:
/// - 設定した部署名の全部で合う人が 0 人 (古い名前を別名として並べてよい)
///
/// 設定に無い部署名で、設定した名前を含む (または含まれる) ものの数も返す (止めずに注意として出す。
/// Python も新旧 2 つの名前だけを読み、似た名前の別の部署は読まない)
pub async fn list_users(z: &Z<'_>, depts: &[String]) -> Result<(Vec<Value>, usize), LedgerError> {
    if depts.is_empty() {
        return Err(LedgerError::Stop(
            "録画を読む部署が設定されていません".into(),
        ));
    }
    let mut users = Vec::new();
    let mut token: Option<String> = None;
    let mut done = false;
    for _ in 0..USER_PAGES {
        let mut path = "/users?page_size=300&status=active".to_string();
        if let Some(t) = &token {
            path.push_str(&format!("&next_page_token={t}"));
        }
        let (st, v) = z.get(&path).await?;
        if st != 200 {
            return Err(ZoomError::Transient(format!("users http {st}")).into());
        }
        users.extend(
            v.get("users")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
        match token_param(&v) {
            Some(t) => token = Some(t),
            None => {
                done = true;
                break;
            }
        }
    }
    if !done {
        return Err(LedgerError::Stop(format!(
            "Zoom の利用者の一覧が {USER_PAGES} ページで終わりませんでした"
        )));
    }
    let similar = check_depts(&users, depts)?;
    Ok((
        users
            .into_iter()
            .filter(|u| depts.iter().any(|d| d == &s(u, "dept")))
            .collect(),
        similar,
    ))
}

/// 部署の設定の書き漏れを見つける (名前は出さない)
fn check_depts(users: &[Value], depts: &[String]) -> Result<usize, LedgerError> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut similar = HashSet::new();
    for u in users {
        let d = u.get("dept").and_then(Value::as_str).unwrap_or("").trim();
        if d.is_empty() {
            continue;
        }
        if let Some(c) = depts.iter().find(|c| c.as_str() == d) {
            *seen.entry(c.as_str()).or_default() += 1;
        } else if depts
            .iter()
            .any(|c| c.contains(d) || d.contains(c.as_str()))
        {
            similar.insert(d.to_string());
        }
    }
    // 古い部署名を新しい名前と並べて書く使い方がある (Python の `DEPT_ALIASES`)ので、名前ごとの 0 人は止めない。
    // 全部で 0 人のとき (2026-11-03 に部署名が変わって録画が 0 件のまま通った形) だけ止める
    if seen.is_empty() {
        return Err(LedgerError::Stop(
            "設定した部署に合う人が Zoom に 1 人もいません (部署名の誤り)".into(),
        ));
    }
    Ok(similar.len())
}

/// ユーザーごと・30 日ごとの録画の一覧 (Python の `list_recordings`)。権限の無いユーザーは空
pub async fn list_recordings(
    z: &Z<'_>,
    users: &[Value],
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<Value>, ZoomError> {
    let mut windows = Vec::new();
    let mut cur = from;
    while cur <= to {
        let end = (cur + chrono::Duration::days(29)).min(to);
        windows.push((cur, end));
        cur = end + chrono::Duration::days(1);
    }
    let jobs: Vec<(&Value, (NaiveDate, NaiveDate))> = users
        .iter()
        .flat_map(|u| windows.iter().map(move |w| (u, *w)))
        .collect();
    let mut stream = futures::stream::iter(jobs)
        .map(|(u, (f, t))| async move {
            let mut out = Vec::new();
            let mut token: Option<String> = None;
            loop {
                let mut path = format!(
                    "/users/{}/recordings?from={f}&to={t}&page_size=300",
                    urlencoding::encode(&s(u, "id"))
                );
                if let Some(tk) = &token {
                    path.push_str(&format!("&next_page_token={tk}"));
                }
                let (st, v) = z.get(&path).await?;
                if st != 200 {
                    break;
                }
                for m in v
                    .get("meetings")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let mut m = m.clone();
                    if let Some(o) = m.as_object_mut() {
                        o.insert(
                            "_host_email".into(),
                            u.get("email").cloned().unwrap_or(Value::Null),
                        );
                        o.insert(
                            "_host_name".into(),
                            json!(format!("{}{}", s(u, "last_name"), s(u, "first_name")).trim()),
                        );
                        o.insert(
                            "_host_dept".into(),
                            u.get("dept").cloned().unwrap_or(Value::Null),
                        );
                    }
                    out.push(m);
                }
                match token_param(&v) {
                    Some(tk) => token = Some(tk),
                    None => break,
                }
            }
            Ok::<_, ZoomError>(out)
        })
        .buffer_unordered(8);
    let mut raw = Vec::new();
    while let Some(r) = stream.next().await {
        raw.extend(r?);
    }
    Ok(raw)
}

/// 参加者 (名前とメールで重ねない) と状態 (Python の `fetch_participants`)
async fn participants(z: &Z<'_>, uuid: &str) -> Result<(Vec<Value>, u16), ZoomError> {
    let mut ps: Vec<(String, String)> = Vec::new();
    let mut status: u16;
    let mut token: Option<String> = None;
    loop {
        let mut path = format!(
            "/past_meetings/{}/participants?page_size=300",
            encode_uuid(uuid)
        );
        if let Some(t) = &token {
            path.push_str(&format!("&next_page_token={t}"));
        }
        let (st, v) = z.get(&path).await?;
        status = st;
        if st != 200 {
            break;
        }
        for x in v
            .get("participants")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            ps.push((s(x, "name"), s(x, "user_email").to_lowercase()));
        }
        match token_param(&v) {
            Some(t) => token = Some(t),
            None => break,
        }
    }
    let mut seen = HashSet::new();
    let out = ps
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .map(|(n, e)| json!({"name": n, "email": e}))
        .collect();
    Ok((out, status))
}

/// 文字起こし・要約の欄 (読まない。前の台帳の値を持つ)
const CARRIED: [&str; 10] = [
    "vtt_state",
    "vtt_raw_path",
    "vtt_path",
    "vtt_chars",
    "speakers",
    "summary_status",
    "zoom_summary_overview",
    "zoom_summary_details",
    "zoom_next_steps",
    "zoom_summary_doc_url",
];

fn empty_carried(k: &str) -> Value {
    match k {
        "vtt_state" => json!("pending"),
        "vtt_chars" | "summary_status" => json!(0),
        "speakers" => json!({}),
        "zoom_summary_details" | "zoom_next_steps" => json!([]),
        _ => json!(""),
    }
}

/// 録画 1 件の台帳の行 (Python の `process_one`。文字起こしと要約は読まない)
async fn process_one(
    z: &Z<'_>,
    m: &Value,
    old: Option<&Value>,
    now: DateTime<Utc>,
) -> Result<Value, ZoomError> {
    let uuid = s(m, "uuid");
    let topic = s(m, "topic");
    let dur = m
        .get("duration")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0);
    let files: Vec<Value> = m
        .get("recording_files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (parts, st) = participants(z, &uuid).await?;
    let (kind, reason, n_guest, n_internal) = classify(&topic, dur, &parts);
    let mut rec = Map::new();
    rec.insert("uuid".into(), json!(uuid));
    rec.insert("uuid_key".into(), json!(uuid_key(&uuid)));
    rec.insert("meeting_id".into(), json!(s(m, "id")));
    rec.insert("topic".into(), json!(topic));
    rec.insert("start_utc".into(), json!(s(m, "start_time")));
    rec.insert("start_jst".into(), json!(to_jst(&s(m, "start_time"))));
    rec.insert("duration_min".into(), json!(dur));
    rec.insert(
        "host_email".into(),
        m.get("_host_email").cloned().unwrap_or(Value::Null),
    );
    rec.insert(
        "host_name".into(),
        m.get("_host_name").cloned().unwrap_or(Value::Null),
    );
    rec.insert(
        "host_dept".into(),
        m.get("_host_dept").cloned().unwrap_or(Value::Null),
    );
    rec.insert("kind".into(), json!(kind));
    rec.insert("kind_reason".into(), json!(reason));
    rec.insert("n_guest".into(), json!(n_guest));
    rec.insert("n_internal".into(), json!(n_internal));
    rec.insert("participants".into(), json!(parts));
    rec.insert("participants_status".into(), json!(st));
    rec.insert(
        "file_types".into(),
        json!(files
            .iter()
            .map(|f| f.get("file_type").cloned().unwrap_or(Value::Null))
            .collect::<Vec<_>>()),
    );
    rec.insert("share_url".into(), json!(s(m, "share_url")));
    rec.insert(
        "fetched_at".into(),
        json!(now.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()),
    );
    for k in CARRIED {
        let v = old
            .and_then(|o| o.get(k))
            .cloned()
            .unwrap_or_else(|| empty_carried(k));
        rec.insert(k.into(), v);
    }
    Ok(Value::Object(rec))
}

/// 台帳を最新にした結果
pub struct LedgerOutcome {
    /// 開始時刻 (UTC) の順の台帳
    pub ledger: Vec<Value>,
    pub attempts: Value,
    pub listed: usize,
    pub targets: usize,
    pub fetched: usize,
    /// 設定に無い似た名前の部署の数 (読んでいない)
    pub similar_depts: usize,
}

/// 入力 (Python の `zoom_fetch` が読むもの)
pub struct LedgerInput<'a> {
    /// 前の台帳 (`meetings.jsonl` の行)
    pub ledger: Vec<Value>,
    /// 内容を読み終えた録画 (`consulting_extracted_main.jsonl` の uuid)
    pub have: HashSet<String>,
    /// 担当コンサルのメール (小文字)
    pub consultant_emails: HashSet<String>,
    /// 契約期間中などに開いたと分かっている会議番号 (`CS_MTG実施日_Zoom由来`)
    pub held: HashSet<String>,
    /// 前の夜までに読もうとした回数 (`nightly_attempts.json`)
    pub attempts: Value,
    pub depts: &'a [String],
}

/// 台帳を最新にする (Python の `fill_from_sheet.zoom_fetch`、夜の更新の分)
pub async fn refresh(
    z: &Z<'_>,
    input: LedgerInput<'_>,
    since: NaiveDate,
    today: NaiveDate,
    now: DateTime<Utc>,
) -> Result<LedgerOutcome, LedgerError> {
    let (users, similar_depts) = list_users(z, input.depts).await?;
    let raw = list_recordings(z, &users, since - chrono::Duration::days(1), today).await?;
    let since_s = since.to_string();
    let mut targets: Map<String, Value> = Map::new();
    for m in &raw {
        let uid = s(m, "uuid");
        if uid.is_empty() || input.have.contains(&uid) {
            continue;
        }
        let ok = TOPIC_PREFIX.is_match(&s(m, "topic"))
            || input
                .consultant_emails
                .contains(&s(m, "_host_email").to_lowercase())
            || input.held.contains(&s(m, "id"));
        let day: String = to_jst(&s(m, "start_time")).chars().take(10).collect();
        if ok && day.as_str() >= since_s.as_str() {
            targets.insert(uid, m.clone());
        }
    }
    let mut ledger: Map<String, Value> = Map::new();
    for r in input.ledger {
        let u = s(&r, "uuid");
        ledger.insert(u, r);
    }
    // 文字起こしのファイルは手元に残らないので、対象は全部読み直す (Python も同じ)
    let mut todo: Vec<Value> = targets.values().cloned().collect();
    for (uid, m) in &targets {
        if !ledger.contains_key(uid) {
            ledger.insert(
                uid.clone(),
                json!({"uuid": uid, "topic": s(m, "topic"), "start_jst": to_jst(&s(m, "start_time")),
                       "host_email": s(m, "_host_email"), "host_name": s(m, "_host_name"),
                       "vtt_state": "pending", "vtt_chars": 0, "meeting_id": s(m, "id"),
                       "participants_status": 0, "participants": [], "share_url": s(m, "share_url"),
                       "file_types": m.get("recording_files").and_then(Value::as_array).map(|a|
                           a.iter().map(|f| f.get("file_type").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>())
                           .unwrap_or_default()}),
            );
        }
    }
    let mut attempts = match input.attempts {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let tries = |m: &Value, a: &Map<String, Value>| {
        a.get(&s(m, "uuid")).and_then(Value::as_i64).unwrap_or(0)
    };
    todo.sort_by_key(|m| std::cmp::Reverse(s(m, "start_time")));
    todo.sort_by_key(|m| tries(m, &attempts));
    let limit = std::env::var("CONSULTING_ZOOM_FETCH_LIMIT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(FETCH_LIMIT);
    todo.truncate(limit);
    for m in &todo {
        let n = tries(m, &attempts) + 1;
        attempts.insert(s(m, "uuid"), json!(n));
    }
    let olds: HashMap<String, Value> = todo
        .iter()
        .filter_map(|m| ledger.get(&s(m, "uuid")).map(|o| (s(m, "uuid"), o.clone())))
        .collect();
    let mut stream = futures::stream::iter(todo.iter())
        .map(|m| process_one(z, m, olds.get(&s(m, "uuid")), now))
        .buffered(6);
    let mut fetched = 0;
    while let Some(rec) = stream.next().await {
        let rec = rec?;
        ledger.insert(s(&rec, "uuid"), rec);
        fetched += 1;
    }
    drop(stream);
    let mut rows: Vec<Value> = ledger.into_iter().map(|(_, v)| v).collect();
    rows.sort_by_key(|m| s(m, "start_utc"));
    Ok(LedgerOutcome {
        ledger: rows,
        attempts: Value::Object(attempts),
        listed: raw.len(),
        targets: targets.len(),
        fetched,
        similar_depts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_and_jst() {
        assert_eq!(uuid_key("abc"), "a9993e364706816aba3e");
        assert_eq!(to_jst("2026-12-22T01:30:00Z"), "2026-12-22 10:30");
        assert_eq!(encode_uuid("a/b"), "a%2Fb");
        assert_eq!(encode_uuid("/ab"), "%252Fab");
    }
}
