//! 案件ごとの「過去の連絡」（電話・メール・MTG・Zoom だけにある電話）。ADR-046。
//!
//! - 一覧の元は専用の Turso の `cs_contact_links`（読むだけ。書くのは別の PC の夜の更新）。
//!   本文と件名は表に無く、HubSpot からその場で読む。
//! - 一覧は案件管理を開ける人の全員。本文は、その案件の担当コンサルと管理者だけ（[`deal_access_with`]）。
//!   件名をだれに見せるかは [`SUBJECT_RULE`] の 1 か所で決める。
//! - 本文は、案件の行として表にある記録だけを読む（番号を変えて、ほかの案件の記録を読めないように）。
//! - 本文・件名・接続先はログに出さない。本文を開いたことは監査の `activity_logs` に残す。
use super::deal_access::{deal_access_with, DealAccess};
use super::{authorized_user, owner_todo, Access, JobReadService, ReadError};
use crate::crm::workspace;
use crate::db::turso_http::{ToSqlTurso, TursoDb};
use crate::handlers::call_quality::sheets::SheetData;
use crate::AppState;
use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tower_sessions::Session;
use ts_rs::TS;

const ENV_URL: &str = "CONTACT_LINKS_TURSO_URL";
const ENV_TOKEN: &str = "CONTACT_LINKS_TURSO_TOKEN";
/// 1 回に返す件数。
const PAGE: usize = 50;
/// Turso を待つ上限。超えたら「いまは読めません」。
const DB_WAIT: Duration = Duration::from_secs(8);
/// つながらなかったあと、次に試すまでの時間（応答しない間、開いた人が 1 人ずつ待たないように）。
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// 「出来事」の記録がほかの案件のものかを確かめるのに待つ上限。超えたら分からないまま返す。
const ELSEWHERE_WAIT: Duration = Duration::from_secs(5);
/// 「○時点」（最後の更新）を覚えておく時間。
const RUN_TTL: Duration = Duration::from_secs(60);

const SRC_CALL: i64 = 1;
const SRC_EMAIL: i64 = 2;
const SRC_MTG: i64 = 3;
/// HubSpot に記録が無く、Zoom の通話履歴にだけある電話。
const SRC_ZOOM_CALL: i64 = 4;
/// `flags` の印: 応募者あてのメール。
const FLAG_TO_APPLICANT: i64 = 2;

/// 担当と管理者でない人に、メールの件名をどこまで隠すか。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // 決定待ちの間、使わない側も残す
enum SubjectRule {
    /// 全部のメールの件名を隠す。
    HideAll,
    /// 応募者あてのメールの件名だけを隠す。
    HideToApplicant,
}
/// **決定待ち**: 顧客あてのメールの件名にも応募者の名前が入ることがあり、印では見分けられない。
/// 決まるまで全部隠す。応募者あてだけにするときは、ここを `HideToApplicant` に変える。
const SUBJECT_RULE: SubjectRule = SubjectRule::HideAll;

fn subject_visible(rule: SubjectRule, level: DealAccess, flags: i64) -> bool {
    level == DealAccess::Full
        || (rule == SubjectRule::HideToApplicant && flags & FLAG_TO_APPLICANT == 0)
}

fn unavailable() -> ReadError {
    ReadError(StatusCode::SERVICE_UNAVAILABLE, "contact_links_unavailable")
}
fn no_store(value: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(value)).into_response()
}

/// 連絡の一覧の Turso。最初に要るときに接続し、つながらなければ次の要求でまた試す。
#[derive(Default)]
pub(super) struct Source {
    config: Option<(String, String)>,
    db: tokio::sync::Mutex<Option<TursoDb>>,
    /// 最後につながらなかった時刻。
    failed_at: std::sync::Mutex<Option<Instant>>,
    run: std::sync::Mutex<Option<(Instant, String)>>,
}
/// 本番で使う 1 つ（接続と失敗の覚えを、一覧とコンサルKPI の案件の詳細で共有する）。
fn shared() -> Arc<Source> {
    static SOURCE: OnceLock<Arc<Source>> = OnceLock::new();
    SOURCE.get_or_init(|| Arc::new(Source::from_env())).clone()
}
impl Source {
    fn from_env() -> Self {
        let value = |key| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        Self {
            config: value(ENV_URL).zip(value(ENV_TOKEN)),
            ..Self::default()
        }
    }
    async fn connect(&self) -> Result<TursoDb, ReadError> {
        let mut slot = self.db.lock().await;
        if let Some(db) = slot.as_ref() {
            return Ok(db.clone());
        }
        // 順番を待っていた人は、先に試した人の失敗をここで見て、すぐ返る。
        let failed = self.failed_at.lock().ok().and_then(|at| *at);
        if failed.is_some_and(|at| at.elapsed() < RETRY_AFTER) {
            return Err(unavailable());
        }
        let (url, token) = self.config.clone().ok_or_else(unavailable)?;
        // reqwest::blocking は async の中で作れない。
        let task = tokio::task::spawn_blocking(move || TursoDb::new(&url, &token).ok());
        let db = tokio::time::timeout(DB_WAIT, task)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        if db.is_none() {
            // 失敗の文には接続先が入るので出さない。
            tracing::warn!("contact links: could not connect");
            if let Ok(mut at) = self.failed_at.lock() {
                *at = Some(Instant::now());
            }
        }
        slot.clone_from(&db);
        db.ok_or_else(unavailable)
    }
    async fn query(
        &self,
        sql: &'static str,
        args: Vec<Box<dyn ToSqlTurso + Send + Sync>>,
    ) -> Result<Vec<HashMap<String, Value>>, ReadError> {
        let db = self.connect().await?;
        let task = tokio::task::spawn_blocking(move || {
            let args: Vec<&dyn ToSqlTurso> =
                args.iter().map(|a| a.as_ref() as &dyn ToSqlTurso).collect();
            db.query(sql, &args).ok()
        });
        let rows = tokio::time::timeout(DB_WAIT, task)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        if rows.is_none() {
            tracing::warn!("contact links: read failed");
        }
        rows.ok_or_else(unavailable)
    }
    /// 最後の更新の時刻。更新の記録が 1 行も無い間（最初の載せの途中）は、読めない扱い。
    async fn as_of(&self) -> Result<String, ReadError> {
        if let Some((at, value)) = self.run.lock().ok().and_then(|run| run.clone()) {
            if at.elapsed() < RUN_TTL {
                return Ok(value);
            }
        }
        let rows = self
            .query(
                "SELECT built_at FROM cs_contact_link_runs ORDER BY id DESC LIMIT 1",
                vec![],
            )
            .await?;
        let value = rows
            .first()
            .and_then(|row| row.get("built_at"))
            .and_then(Value::as_str)
            .ok_or_else(unavailable)?
            .to_owned();
        if let Ok(mut run) = self.run.lock() {
            *run = Some((Instant::now(), value.clone()));
        }
        Ok(value)
    }
    /// 案件 1 つの新しい順。`after` があればその次から。
    async fn page(
        &self,
        deal: i64,
        kind: Kind,
        after: Option<&Key>,
    ) -> Result<Vec<Link>, ReadError> {
        // 種類の指定が無いときは 1〜4 の全部。
        let [a, b] = kind.sources();
        let first = Key {
            at: i64::MAX,
            src: i64::MAX,
            item_id: String::new(),
        };
        let after = after.unwrap_or(&first).clone();
        self.query(
            "SELECT at,src,item_id,owner_id,dir,dur,term,flags FROM cs_contact_links \
             WHERE deal_id=?1 AND (at,src,item_id)<(?2,?3,?4) AND (?5=0 OR src IN (?5,?6)) \
             ORDER BY at DESC,src DESC,item_id DESC LIMIT ?7",
            vec![
                Box::new(deal),
                Box::new(after.at),
                Box::new(after.src),
                Box::new(after.item_id),
                Box::new(a),
                Box::new(b),
                Box::new(PAGE as i64 + 1),
            ],
        )
        .await?
        .iter()
        .map(|row| Link::from_row(row).ok_or_else(unavailable))
        .collect()
    }
    /// この案件の行として表にある記録の全部（「種類.番号」）。
    async fn ids(&self, deal: i64) -> Result<Vec<String>, ReadError> {
        let rows = self
            .query(
                "SELECT src,item_id FROM cs_contact_links WHERE deal_id=?1",
                vec![Box::new(deal)],
            )
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let src = row.get("src")?.as_i64()?;
                Some(format!("{src}.{}", row.get("item_id")?.as_str()?))
            })
            .collect())
    }
    /// `keys`（種類と番号）のうち、この案件の行には無く、ほかの案件の行としてあるもの。
    ///
    /// 表の主キーは案件の番号から始まるので、番号だけで引くには索引 `cs_contact_links_item (src,item_id)` が要る。
    /// `INDEXED BY` を付け、索引が無いときは表の全部を読まずに失敗させる（分からない扱い）。
    async fn elsewhere(
        &self,
        deal: i64,
        keys: &[(i64, String)],
    ) -> Result<HashSet<(i64, String)>, ReadError> {
        self.as_of().await?;
        let rows = self
            .query(
                ELSEWHERE_SQL,
                vec![Box::new(deal), Box::new(json!(keys).to_string())],
            )
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some((
                    row.get("src")?.as_i64()?,
                    row.get("item_id")?.as_str()?.to_owned(),
                ))
            })
            .collect())
    }
    /// この記録が、この案件の行として表にあるか。
    async fn has(&self, deal: i64, key: &Key) -> Result<bool, ReadError> {
        let rows = self
            .query(
                "SELECT 1 AS found FROM cs_contact_links \
                 WHERE deal_id=?1 AND at=?2 AND src=?3 AND item_id=?4",
                vec![
                    Box::new(deal),
                    Box::new(key.at),
                    Box::new(key.src),
                    Box::new(key.item_id.clone()),
                ],
            )
            .await?;
        Ok(!rows.is_empty())
    }
}

const ELSEWHERE_SQL: &str = "SELECT l.src AS src,l.item_id AS item_id \
     FROM json_each(?2) AS k CROSS JOIN cs_contact_links AS l INDEXED BY cs_contact_links_item \
     ON l.src=json_extract(k.value,'$[0]') AND l.item_id=json_extract(k.value,'$[1]') \
     GROUP BY l.src,l.item_id HAVING MAX(l.deal_id=?1)=0";

/// コンサルKPI の案件の詳細の出来事に、ほかの案件の記録として一覧に入っているものの印（`elsewhere: true`）を付ける。
/// シートの記録は付け直す前の案件に付いたままのことがあり、そのまま出すと同じ連絡が 2 つの案件に出る。
/// 確かめられたかを `meta.elsewhere` に入れる（`ok` / `unknown`。`unknown` のときは印を付けない）。
pub(crate) async fn mark_elsewhere(v: &mut Value) {
    mark_elsewhere_with(shared(), v).await;
}
async fn mark_elsewhere_with(source: Arc<Source>, v: &mut Value) {
    let key_of = |event: &Value| {
        let (src, id) = match event["kind"].as_str()? {
            "call" => (SRC_CALL, &event["call_id"]),
            "email" => (SRC_EMAIL, &event["mail_id"]),
            "mtg" => (SRC_MTG, &event["recording_id"]),
            _ => return None,
        };
        let id = id.as_str().filter(|id| !id.is_empty())?;
        Some((src, id.to_owned()))
    };
    let deal = v["deal"]["deal_id"].as_str().and_then(|d| d.parse().ok());
    let keys: Vec<_> = v["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(key_of)
        .collect();
    let (Some(deal), false) = (deal, keys.is_empty()) else {
        return;
    };
    // 別のタスクで待つ。先に返すときも、接続の失敗は最後まで見て覚える。
    let task = tokio::spawn(async move { source.elsewhere(deal, &keys).await });
    let found = tokio::time::timeout(ELSEWHERE_WAIT, task)
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(Result::ok);
    v["meta"]["elsewhere"] = json!(if found.is_some() { "ok" } else { "unknown" });
    let Some(found) = found else { return };
    for event in v["events"].as_array_mut().into_iter().flatten() {
        if key_of(event).is_some_and(|key| found.contains(&key)) {
            event["elsewhere"] = json!(true);
        }
    }
}

/// 表の主キーのうち、案件の番号を除いた部分。画面とは「時刻.種類.番号」の文字でやり取りする。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    at: i64,
    src: i64,
    item_id: String,
}
impl Key {
    fn text(&self) -> String {
        format!("{}.{}.{}", self.at, self.src, self.item_id)
    }
    fn parse(text: &str) -> Result<Self, ReadError> {
        let invalid = || ReadError(StatusCode::BAD_REQUEST, "contact_key_invalid");
        if text.len() > 200 {
            return Err(invalid());
        }
        let mut parts = text.splitn(3, '.');
        let mut number = || parts.next().and_then(|v| v.parse::<i64>().ok());
        let (at, src) = number().zip(number()).ok_or_else(invalid)?;
        let item_id = parts.next().filter(|v| !v.is_empty()).ok_or_else(invalid)?;
        Ok(Self {
            at,
            src,
            item_id: item_id.to_owned(),
        })
    }
}

struct Link {
    key: Key,
    owner_id: Option<String>,
    dir: Option<i64>,
    dur: Option<i64>,
    term: i64,
    flags: i64,
}
impl Link {
    fn from_row(row: &HashMap<String, Value>) -> Option<Self> {
        let number = |key: &str| row.get(key).and_then(Value::as_i64);
        Some(Self {
            key: Key {
                at: number("at")?,
                src: number("src")?,
                item_id: row.get("item_id")?.as_str()?.to_owned(),
            },
            owner_id: number("owner_id").map(|id| id.to_string()),
            dir: number("dir"),
            dur: number("dur"),
            term: number("term")?,
            flags: number("flags")?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    All,
    Call,
    Email,
    Mtg,
}
impl Kind {
    /// 表の `src`。電話は、HubSpot の記録と Zoom だけの記録の両方。0 は絞らない。
    fn sources(self) -> [i64; 2] {
        match self {
            Kind::All => [0, 0],
            Kind::Call => [SRC_CALL, SRC_ZOOM_CALL],
            Kind::Email => [SRC_EMAIL, SRC_EMAIL],
            Kind::Mtg => [SRC_MTG, SRC_MTG],
        }
    }
}

#[derive(Serialize, TS)]
struct ContactLinks {
    #[ts(type = "'ready' | 'unavailable'")]
    status: &'static str,
    /// 最後の更新の時刻（一覧の「○時点」）。
    as_of: Option<String>,
    /// full = 担当か管理者 / limited = それ以外 / unknown = 担当の情報をまだ読めていない。
    #[ts(type = "'full' | 'limited' | 'unknown'")]
    access: &'static str,
    /// 件名か相手の名前を HubSpot から読めなかった。
    subjects_failed: bool,
    rows: Vec<ContactLinkRow>,
    /// 最初のページだけ: この一覧に入っている記録の全部（「種類.番号」。種類は 1 電話・2 メール・3 MTG・4 Zoom だけの電話）。
    /// 「出来事」に同じ記録を 2 回出さず、一覧に無い記録は消さないために使う。
    listed_ids: Vec<String>,
    /// 続きがあるとき、次の要求の `after` に渡す。
    next: Option<String>,
}
#[derive(Serialize, TS)]
struct ContactLinkRow {
    /// 本文を開くときに渡す。
    key: String,
    item_id: String,
    #[ts(type = "'call' | 'email' | 'mtg' | 'zoom_call'")]
    kind: &'static str,
    /// UNIX 秒。
    #[ts(type = "number")]
    at: i64,
    /// 社内のだれが。担当者の一覧に無ければ null。
    person: Option<String>,
    /// 相手の名前（HubSpot でその記録に付いている担当者）。担当と管理者だけに返す。
    counterpart: Option<String>,
    #[ts(type = "'out' | 'in' | null")]
    direction: Option<&'static str>,
    /// 電話の長さ（秒）。
    #[ts(type = "number | null")]
    seconds: Option<i64>,
    #[ts(type = "'in' | 'before' | 'after' | null")]
    term: Option<&'static str>,
    subject: Option<String>,
    /// 件名を見せない人への返事（件名があるかどうかも含めて伝えない）。
    subject_hidden: bool,
    can_open: bool,
}

impl ContactLinks {
    fn unavailable() -> Self {
        Self {
            status: "unavailable",
            as_of: None,
            access: "unknown",
            subjects_failed: false,
            rows: vec![],
            listed_ids: vec![],
            next: None,
        }
    }
}

fn to_row(
    link: &Link,
    level: DealAccess,
    rule: SubjectRule,
    names: &HashMap<&str, &str>,
    subjects: &BTreeMap<String, String>,
    counterparts: &BTreeMap<String, String>,
    mtg: Option<&SheetData>,
) -> ContactLinkRow {
    let email = link.key.src == SRC_EMAIL;
    let visible = subject_visible(rule, level, link.flags);
    ContactLinkRow {
        key: link.key.text(),
        item_id: link.key.item_id.clone(),
        kind: match link.key.src {
            SRC_EMAIL => "email",
            SRC_MTG => "mtg",
            SRC_ZOOM_CALL => "zoom_call",
            _ => "call",
        },
        at: link.key.at,
        person: link
            .owner_id
            .as_deref()
            .and_then(|id| names.get(id))
            .map(|name| (*name).to_owned()),
        counterpart: (level == DealAccess::Full)
            .then(|| counterparts.get(&link.key.item_id).cloned())
            .flatten(),
        direction: match link.dir {
            Some(0) => Some("out"),
            Some(1) => Some("in"),
            _ => None,
        },
        seconds: link.dur,
        term: match link.term {
            0 => Some("in"),
            1 => Some("before"),
            2 => Some("after"),
            _ => None,
        },
        subject: (email && visible)
            .then(|| subjects.get(&link.key.item_id).cloned())
            .flatten(),
        subject_hidden: email && !visible,
        can_open: level == DealAccess::Full
            && match link.key.src {
                SRC_ZOOM_CALL => false,
                // 議事を抜き出していない MTG は、開いても何も無い。シートが手元に無いときは開かせる。
                SRC_MTG => mtg.is_none_or(|sheet| {
                    minutes(sheet, &link.key.item_id).is_some_and(|m| !m.items.is_empty())
                }),
                _ => true,
            },
    }
}

/// メールの件名をまとめて読む（1 画面で HubSpot 1 回。同じ組は 5 分覚える）。
/// 消えたメールは結果に無いだけで、失敗にしない。
async fn read_subjects(
    service: &JobReadService,
    ids: &[String],
) -> Result<BTreeMap<String, String>, ReadError> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let cache_key = format!("contact_subjects:{}", ids.join(","));
    if let Some(found) = service
        .page_cache
        .get(&cache_key)
        .and_then(|v| serde_json::from_value(v).ok())
    {
        return Ok(found);
    }
    let found: BTreeMap<String, String> = service
        .hs
        .batch_read("emails", ids, &["hs_email_subject"])
        .await
        .map_err(super::client_error)?
        .into_iter()
        .filter_map(|r| {
            let subject = r.properties.get("hs_email_subject")?.as_deref()?.trim();
            (!subject.is_empty()).then(|| (r.id.clone(), subject.to_owned()))
        })
        .collect();
    service.page_cache.put(cache_key, json!(found));
    Ok(found)
}

/// 電話・メールに付いている担当者の名前（記録の番号 → 名前）。1 画面で HubSpot は最大 3 回、同じ組は 5 分覚える。
async fn read_counterparts(
    service: &JobReadService,
    links: &[Link],
) -> Result<BTreeMap<String, String>, ReadError> {
    let ids = |src: i64| -> Vec<String> {
        links
            .iter()
            .filter(|l| l.key.src == src)
            .map(|l| l.key.item_id.clone())
            .collect()
    };
    let (calls, emails) = (ids(SRC_CALL), ids(SRC_EMAIL));
    if calls.is_empty() && emails.is_empty() {
        return Ok(BTreeMap::new());
    }
    let cache_key = format!(
        "contact_counterparts:{}:{}",
        calls.join(","),
        emails.join(",")
    );
    if let Some(found) = service
        .page_cache
        .get(&cache_key)
        .and_then(|v| serde_json::from_value(v).ok())
    {
        return Ok(found);
    }
    let contacts_of = |object: &'static str, ids: Vec<String>| async move {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        service
            .hs
            .batch_association_ids(object, "contacts", &ids)
            .await
            .map_err(super::client_error)
    };
    let (mut linked, more) =
        tokio::try_join!(contacts_of("calls", calls), contacts_of("emails", emails))?;
    linked.extend(more);
    let contacts: Vec<String> = linked
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut names: HashMap<String, String> = HashMap::new();
    if !contacts.is_empty() {
        let records = service
            .hs
            .batch_read("contacts", &contacts, &["lastname", "firstname"])
            .await
            .map_err(super::client_error)?;
        for record in records {
            let name = ["lastname", "firstname"]
                .iter()
                .filter_map(|key| record.properties.get(*key)?.as_deref())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !name.is_empty() {
                names.insert(record.id, name);
            }
        }
    }
    let found: BTreeMap<String, String> = linked
        .into_iter()
        .filter_map(|(item, contacts)| {
            let mut all: Vec<&str> = contacts
                .iter()
                .filter_map(|id| names.get(id).map(String::as_str))
                .collect();
            all.sort_unstable();
            all.dedup();
            let more = all.len().saturating_sub(2);
            all.truncate(2);
            let text = all.join("、");
            (!text.is_empty()).then(|| {
                let text = if more > 0 {
                    format!("{text} ほか{more}人")
                } else {
                    text
                };
                (item, text)
            })
        })
        .collect();
    service.page_cache.put(cache_key, json!(found));
    Ok(found)
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    kind: Kind,
    after: Option<String>,
}

fn deal_number(id: &str) -> Result<i64, ReadError> {
    super::valid_id(id)?;
    id.parse()
        .map_err(|_| ReadError(StatusCode::BAD_REQUEST, "invalid_record_id"))
}

async fn list(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Extension(source): Extension<Arc<Source>>,
    session: Session,
    Path(id): Path<String>,
    Query(query): Query<ListQuery>,
) -> Result<Response, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    let deal = deal_number(&id)?;
    let after = query.after.as_deref().map(Key::parse).transpose()?;
    let read = async {
        let as_of = source.as_of().await?;
        let ids = async {
            if after.is_some() {
                return Ok(vec![]);
            }
            source.ids(deal).await
        };
        let (links, ids) = tokio::try_join!(source.page(deal, query.kind, after.as_ref()), ids)?;
        Ok::<_, ReadError>((as_of, links, ids))
    };
    let Ok((as_of, mut links, listed_ids)) = read.await else {
        return Ok(no_store(ContactLinks::unavailable()));
    };
    let next = (links.len() > PAGE).then(|| {
        links.truncate(PAGE);
        links[PAGE - 1].key.text()
    });

    let service = access.service.as_deref();
    let snapshot = match service {
        Some(service) => owner_todo::view(service).await.snapshot,
        None => None,
    };
    let level = deal_access_with(&state, service, &id, &email).await;
    let wanted: Vec<String> = links
        .iter()
        .filter(|l| l.key.src == SRC_EMAIL && subject_visible(SUBJECT_RULE, level, l.flags))
        .map(|l| l.key.item_id.clone())
        .collect();
    // 相手の名前は、担当と管理者のときだけ読む。
    let shown: &[Link] = if level.is_full() { &links } else { &[] };
    let (subjects, counterparts) = match service {
        Some(service) => tokio::join!(
            read_subjects(service, &wanted),
            read_counterparts(service, shown)
        ),
        None if wanted.is_empty() => (Ok(BTreeMap::new()), Ok(BTreeMap::new())),
        None => (Err(unavailable()), Err(unavailable())),
    };
    let names: HashMap<&str, &str> = snapshot
        .iter()
        .flat_map(|s| &s.owners)
        .map(|o| (o.id.as_str(), o.name.as_str()))
        .collect();
    // 議事のシートは手元にあるときだけ見る（一覧のために読みに行かない）。
    let mtg = match crate::handlers::call_quality::routes::cq_state() {
        Ok(cq) => {
            cq.store
                .latest(crate::handlers::cs_dashboard::SHEET_MTG)
                .await
        }
        Err(_) => None,
    };
    let subjects_failed = subjects.is_err() || counterparts.is_err();
    let subjects = subjects.unwrap_or_default();
    let counterparts = counterparts.unwrap_or_default();
    Ok(no_store(ContactLinks {
        status: "ready",
        as_of: Some(as_of),
        access: match level {
            DealAccess::Full => "full",
            DealAccess::Limited => "limited",
            DealAccess::Unknown => "unknown",
        },
        subjects_failed,
        rows: links
            .iter()
            .map(|l| {
                to_row(
                    l,
                    level,
                    SUBJECT_RULE,
                    &names,
                    &subjects,
                    &counterparts,
                    mtg.as_deref(),
                )
            })
            .collect(),
        listed_ids,
        next,
    }))
}

#[derive(Debug, Default, Serialize, TS)]
struct ContactBody {
    /// メールの件名・電話の題名・MTG の件名。
    title: Option<String>,
    from: Option<String>,
    to: Option<String>,
    /// 平文の本文。
    text: Option<String>,
    /// HTML の本文（画面で無害化してから出す）。
    html: Option<String>,
    /// MTG の議事（やること・決定事項など）。
    items: Vec<ContactBodyItem>,
}
#[derive(Debug, Serialize, TS)]
struct ContactBodyItem {
    label: String,
    text: String,
}

fn not_found() -> ReadError {
    ReadError(StatusCode::NOT_FOUND, "contact_not_found")
}

async fn read_record(
    service: &JobReadService,
    src: i64,
    id: &str,
) -> Result<ContactBody, ReadError> {
    let (object, properties): (_, &[&str]) = if src == SRC_EMAIL {
        (
            "emails",
            &[
                "hs_email_subject",
                "hs_email_text",
                "hs_email_html",
                "hs_email_from_email",
                "hs_email_to_email",
            ],
        )
    } else {
        ("calls", &["hs_call_title", "hs_call_body"])
    };
    let record = service
        .hs
        .batch_read(object, &[id.to_owned()], properties)
        .await
        .map_err(super::client_error)?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(not_found)?;
    let get = |key: &str| {
        record
            .properties
            .get(key)
            .and_then(|v| v.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let plain =
        |key: &str| get(key).and_then(|v| workspace::plain_text(v, workspace::MAX_FULL_TEXT_CHARS));
    Ok(if src == SRC_EMAIL {
        ContactBody {
            title: plain("hs_email_subject"),
            from: get("hs_email_from_email").map(str::to_owned),
            to: get("hs_email_to_email").map(str::to_owned),
            text: plain("hs_email_text"),
            html: get("hs_email_html")
                .filter(|v| v.contains('<'))
                .map(|v| v.chars().take(workspace::MAX_HTML_CHARS).collect()),
            items: vec![],
        }
    } else {
        ContactBody {
            title: plain("hs_call_title"),
            text: plain("hs_call_body"),
            ..ContactBody::default()
        }
    })
}

/// MTG の議事。夜の更新が書いたシート（`CS_MTG`）の、同じ録画の行。
fn minutes(sheet: &SheetData, recording: &str) -> Option<ContactBody> {
    let row = sheet
        .rows
        .iter()
        .find(|r| sheet.get(r, "録画UUID").trim() == recording)?;
    let text = |column: &str| {
        let value = sheet.get(row, column).trim();
        (!value.is_empty()).then(|| value.to_owned())
    };
    Some(ContactBody {
        title: text("件名"),
        items: [
            ("議題", "議題"),
            ("決まったこと", "決定事項"),
            ("やること", "やること"),
            ("顧客の懸念", "顧客の懸念"),
            ("前向きな点", "前向きシグナル"),
            ("リスク", "リスク判定"),
            ("リスクの理由", "リスク理由"),
            ("次回予定", "次回予定"),
        ]
        .into_iter()
        .filter_map(|(label, column)| {
            Some(ContactBodyItem {
                label: label.to_owned(),
                text: text(column)?,
            })
        })
        .collect(),
        ..ContactBody::default()
    })
}

async fn read_minutes(recording: &str) -> Result<ContactBody, ReadError> {
    let failed = || ReadError(StatusCode::SERVICE_UNAVAILABLE, "consulting_unavailable");
    let cq = crate::handlers::call_quality::routes::cq_state().map_err(|_| failed())?;
    let (sheet, _) = cq
        .store
        .get(&cq.client, crate::handlers::cs_dashboard::SHEET_MTG)
        .await
        .map_err(|_| failed())?;
    // 表にはあるがシートに無い録画は、議事が無いだけ（失敗にしない）。
    Ok(minutes(&sheet, recording).unwrap_or_default())
}

#[derive(Deserialize)]
struct BodyQuery {
    key: String,
}

async fn body(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Extension(source): Extension<Arc<Source>>,
    session: Session,
    Path(id): Path<String>,
    Query(query): Query<BodyQuery>,
) -> Result<Response, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    let deal = deal_number(&id)?;
    let key = Key::parse(&query.key)?;
    let service = access.service.as_deref().ok_or(ReadError(
        StatusCode::SERVICE_UNAVAILABLE,
        "hubspot_not_configured",
    ))?;
    // 1. 担当か管理者か。2. この案件の行か。両方を確かめるまで HubSpot・シートを読まない。
    match deal_access_with(&state, Some(service), &id, &email).await {
        DealAccess::Full => {}
        DealAccess::Limited => return Err(ReadError(StatusCode::FORBIDDEN, "contact_body_denied")),
        DealAccess::Unknown => {
            return Err(ReadError(
                StatusCode::SERVICE_UNAVAILABLE,
                "deal_owner_unavailable",
            ))
        }
    }
    source.as_of().await?;
    if key.src == SRC_ZOOM_CALL || !source.has(deal, &key).await? {
        return Err(not_found());
    }
    let found = if key.src == SRC_MTG {
        read_minutes(&key.item_id).await?
    } else {
        read_record(service, key.src, &key.item_id).await?
    };
    crate::audit::record_event(
        &state.audit,
        &session,
        "open_contact_body",
        "deal",
        &id,
        &json!({"src": key.src, "item_id": key.item_id}).to_string(),
    )
    .await;
    Ok(no_store(found))
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/job-copy/deals/{id}/contacts", get(list))
        .route("/api/job-copy/deals/{id}/contacts/body", get(body))
        .layer(Extension(shared()))
}

#[cfg(test)]
#[path = "contact_links_tests.rs"]
mod tests;
