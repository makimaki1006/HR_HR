//! 転載案の作成・保存・書き出し（ADR-042）。HubSpot は元の求人 1 件を読むだけで、書かない。
//! 案は既存の監査 Turso の `job_copy_transfer_drafts` に、元の求人 x 媒体で 1 行持つ。
//! 書き込みは「作る」「保存」「確認した」「入れた記録」を押したときの 1 文だけ。AirWork の求人とは結び付けない（元の求人だけを持つ）。
//! 確認のときに読む同じ会社の AirWork の求人番号は、宛先の顧客を取り違えないための根拠で、求人どうしの対応ではない。
#[path = "transfer_live.rs"]
pub(crate) mod live;
#[path = "transfer_posts.rs"]
mod posts;
use super::{authorized_user, valid_id, Access, JobReadService, ReadError};
use crate::{
    crm::pending,
    job_gen::{
        handlers::load_ng_rules,
        rikurozi,
        transfer::{
            self as core, candidate::Seen, Account, Confirmation, Customer, CustomerAccount, Row,
            Source, TransferDraft,
        },
    },
    AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};
use tower_sessions::Session;
use ts_rs::TS;

const PROPERTIES: &[&str] = &[
    "hs_name",
    "id_hrhakkaa",
    "id_shop_hrhakkaa",
    "hrh_kyuujinhyou_honbun",
    "hrh_kyuujinhyou_gazou",
    "todoufuken",
    "shikuchouson",
    "kinmuchi_juusho",
    "qinwude",
];
/// 転載作業へ渡すファイルの形式の名前。
const HANDOFF: &str = "handoff";
/// 確認の前に人が見るためのファイルの形式の名前。
const PREVIEW: &str = "preview";
/// 投稿画面に貼る文（ジモティーのコピー）の形式の名前。ファイルと同じ条件で渡す。
const COPY: &str = "copy";
/// 1 項目の上限。元の求人の本文（HubSpot の 65,536 字）より長い値は受け取らない。
const VALUE_MAX: usize = 66_000;
/// 短くする処理を待つ上限。
const SHORTEN_LIMIT: Duration = Duration::from_secs(240);

/// 選べる媒体と、この求人で作ってある案。
#[derive(Debug, Serialize, TS)]
pub struct TransferList {
    /// (媒体の id, 名前)。
    pub media: Vec<(String, String)>,
    pub drafts: Vec<TransferDraft>,
    /// この求人を媒体に入れた記録（全部の媒体、古い順）。
    pub posts: Vec<posts::TransferPost>,
    /// いま見ている人。自分の「入れ始め」を見分ける。
    pub me: String,
    /// 転載先の媒体で、もう公開中の求人（AirWork とリクロジだけ。無い媒体は入らない）。
    pub live: Vec<live::TransferLive>,
    /// 公開中の求人を読めなかった。無いとは言えない。
    pub live_unread: bool,
    /// 同じ会社のほかの取引に付いた求人は見られなかった。
    pub live_company_unread: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    /// 作り直すときに、画面で見ている案の保存時刻。初めて作るときは null。
    replaces: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveBody {
    values: Row,
    #[serde(default)]
    account: Option<Account>,
    /// 画面で見ている案の保存時刻。ほかの人が先に保存していたら断る。
    base: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShortenBody {
    key: String,
    text: String,
    max_chars: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmBody {
    /// 画面で見て確認した案の保存時刻。
    base: String,
    /// 人が見たと印を付けた要確認（項目 → 見たときの文）。元の求人の分は [`core::SEEN_SOURCE`]。
    seen: BTreeMap<String, Vec<String>>,
}
#[derive(Clone)]
struct Saved {
    medium: String,
    source: Source,
    values: Row,
    account: Account,
    /// 確認の記録と、そのとき読んだ顧客の根拠。
    confirmation: Option<(Confirmation, Customer)>,
    created_by: String,
    created_at: String,
    updated_by: String,
    updated_at: String,
}

const COLUMNS: &str =
    "medium,source,field_values,account,confirmation,created_by,created_at,updated_by,updated_at";

fn err(status: StatusCode, code: &'static str) -> ReadError {
    ReadError(status, code)
}
/// 案件管理を開ける人のうち、テスターだけに使わせる（読む・作る・保存する・確認する・出すの全部）。
async fn tester_user(
    state: &AppState,
    access: &Access,
    session: &Session,
) -> Result<String, ReadError> {
    let email = authorized_user(state, access, session).await?;
    crate::auth::consulting_testers::require(session, state).await?;
    Ok(email)
}
fn unavailable() -> ReadError {
    err(StatusCode::SERVICE_UNAVAILABLE, "transfer_unavailable")
}
fn conflict() -> ReadError {
    err(StatusCode::CONFLICT, "transfer_conflict")
}
fn csrf(headers: &HeaderMap) -> Result<(), ReadError> {
    let ok = headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        == Some("fetch");
    ok.then_some(())
        .ok_or_else(|| err(StatusCode::FORBIDDEN, "csrf_required"))
}
fn known_medium(id: &str) -> Result<(), ReadError> {
    core::media()
        .iter()
        .any(|(m, _)| *m == id)
        .then_some(())
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "transfer_medium_unknown"))
}
fn json_no_store(value: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(value)).into_response()
}
fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/job-copy/listings/{id}/transfer-drafts", get(list))
        .route(
            "/api/job-copy/listings/{id}/transfer-drafts/{medium}",
            post(create).put(save),
        )
        .route(
            "/api/job-copy/listings/{id}/transfer-drafts/{medium}/files/{format}",
            get(file),
        )
        .route(
            "/api/job-copy/listings/{id}/transfer-drafts/{medium}/confirm",
            post(confirm),
        )
        .route(
            "/api/job-copy/listings/{id}/transfer-drafts/{medium}/shorten",
            post(shorten),
        )
        .route(
            "/api/job-copy/listings/{id}/transfer-drafts/{medium}/posts",
            post(posts::add),
        )
}

/// 紹介会社の名前と許可番号の設定（環境変数 `PLACEMENT_PERMIT_COMPANY` と `PLACEMENT_PERMIT_NUMBER`）。
/// 元の求人の紹介会社がこの会社のときだけ番号を入れる。片方だけ・番号の形が違うときは使わず、人が入れる。
fn permit() -> Option<core::Permit> {
    let read = |key| std::env::var(key).unwrap_or_default();
    let (company, number) = (
        read("PLACEMENT_PERMIT_COMPANY"),
        read("PLACEMENT_PERMIT_NUMBER"),
    );
    let permit = core::Permit::from_settings(&company, &number);
    if permit.is_none() && !(company.trim().is_empty() && number.trim().is_empty()) {
        tracing::warn!("転載案: 許可番号の設定がそろっていないか、形が違うので使わない");
    }
    permit
}

impl JobReadService {
    /// 元の求人 1 件を読む。HRハッカーの求人だけが対象。
    async fn transfer_source(&self, id: &str) -> Result<Source, ReadError> {
        let record = self
            .batch("0-420", &[id.to_owned()], PROPERTIES)
            .await?
            .remove(0);
        let missing = |code| err(StatusCode::UNPROCESSABLE_ENTITY, code);
        let hrh_id = record
            .value("id_hrhakkaa")
            .ok_or_else(|| missing("hrh_source_required"))?;
        let body = record
            .value("hrh_kyuujinhyou_honbun")
            .ok_or_else(|| missing("hrh_body_missing"))?;
        let parsed = super::hrh_copy::fields84(body);
        if parsed.is_empty() {
            return Err(missing("hrh_fields_missing"));
        }
        let mut row: Row = parsed.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        let images = super::hrh_copy::fields(record.value("hrh_kyuujinhyou_gazou").unwrap_or(""));
        for column in ["画像1", "画像2", "画像3"] {
            let url = images.get(column).filter(|u| u.starts_with("https://"));
            row.insert(column.into(), url.cloned().unwrap_or_default());
        }
        let text = |key: &str| record.value(key).unwrap_or("").trim().to_owned();
        Ok(Source {
            listing_id: id.into(),
            hrh_id: hrh_id.into(),
            name: text("hs_name"),
            row,
            prefecture: text("todoufuken"),
            city: text("shikuchouson"),
            address: Some(text("kinmuchi_juusho"))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| text("qinwude")),
            store: record
                .value("id_shop_hrhakkaa")
                .and_then(rikurozi::store_from_env),
            permit: permit(),
            permit_changed: false,
            airwork_direct: true,
            direct: None,
            hints: None,
            hints_login: String::new(),
        })
    }

    /// 元の求人 → 取引 → 会社とたどり、その会社の AirWork のアカウントと求人番号を読む。
    /// 会社が 1 社に決まらないときは None（推測しない）。
    async fn transfer_customer(&self, id: &str) -> Result<Option<Customer>, ReadError> {
        Ok(self.transfer_scope(id).await?.map(|scope| scope.customer))
    }
    /// [`Self::transfer_customer`] と、その会社のほかの求人（前の案と、いまの AirWork の求人を引くため）。
    async fn transfer_scope(&self, id: &str) -> Result<Option<Scope>, ReadError> {
        const LOGIN: &str = "airwork_account_login_id";
        let flat = |map: BTreeMap<String, Vec<String>>| {
            map.into_values().flatten().collect::<BTreeSet<_>>()
        };
        let deals = self.all_associations("0-420", id, "deals").await?;
        let companies = flat(self.association_map("deals", &deals, "companies").await?);
        let mut companies = companies.into_iter();
        let (Some(company_id), None) = (companies.next(), companies.next()) else {
            return Ok(None);
        };
        let deals = self
            .all_associations("companies", &company_id, "deals")
            .await?;
        let ids: Vec<String> = flat(self.association_map("deals", &deals, "0-420").await?)
            .into_iter()
            .collect();
        if ids.len() > 2000 {
            return Err(super::fail("transfer_scope_too_large"));
        }
        let mut accounts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut live: Vec<(String, String)> = Vec::new();
        for row in self
            .batch("0-420", &ids, &["id_airwork", LOGIN, "kyuujin_status"])
            .await?
        {
            let text = |key| row.value(key).map(str::trim).filter(|v| !v.is_empty());
            if let (Some(login), Some(job)) = (text(LOGIN), text("id_airwork")) {
                accounts.entry(login.into()).or_default().insert(job.into());
                if text("kyuujin_status") == Some("公開中") {
                    live.push((row.id.clone(), login.into()));
                }
            }
        }
        let customer = Customer {
            company_id,
            airwork: accounts
                .into_iter()
                .map(|(login_id, jobs)| CustomerAccount {
                    login_id,
                    job_ids: jobs.into_iter().collect(),
                })
                .collect(),
        };
        Ok(Some(Scope {
            customer,
            listing_ids: ids,
            live,
        }))
    }
    /// 転載先のアカウントの、いま掲載中の AirWork の求人の本文（新しい順に [`POSTED_MAX`] 件まで）。
    async fn posted_bodies(&self, scope: &Scope, login: &str) -> Result<Vec<String>, ReadError> {
        const BODY: &str = "aw_kyuujinhyou_honbun";
        let mut ids: Vec<String> = scope
            .live
            .iter()
            .filter(|(_, l)| l == login)
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort_by_key(|id| std::cmp::Reverse(id.parse::<u64>().unwrap_or(0)));
        ids.truncate(POSTED_MAX);
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.batch("0-420", &ids, &[BODY]).await?;
        Ok(rows
            .iter()
            .filter_map(|r| r.value(BODY))
            .map(str::to_owned)
            .collect())
    }
}

/// 元の求人の会社と、その会社の求人。
struct Scope {
    customer: Customer,
    /// その会社の取引に付いた求人（元の求人を含む）。
    listing_ids: Vec<String>,
    /// 掲載中の AirWork の求人の（求人票の ID, アカウント）。
    live: Vec<(String, String)>,
}
/// 決めごとを読む、掲載中の AirWork の求人の数。
const POSTED_MAX: usize = 30;
/// 引き継ぎに使う前の案の数。
const PRIORS_MAX: usize = 20;

/// 同じ顧客の AirWork の求人が使っているアカウント。1 つに決まるときだけ入れる。
fn account_of(scope: &Result<Option<Scope>, ReadError>) -> Account {
    let blank = |note: &str| Account {
        login_note: note.into(),
        ..Account::default()
    };
    let customer = match scope {
        Ok(Some(scope)) => &scope.customer,
        Ok(None) => {
            return blank("元の求人の会社が 1 社に決まらないため、アカウントを決められません。")
        }
        Err(_) => return blank("HubSpot から読めませんでした。確かめて入れてください。"),
    };
    match customer.airwork.as_slice() {
        [] => blank("この顧客の AirWork の求人に、アカウントの記録がありません。"),
        [one] => Account {
            login_id: one.login_id.clone(),
            login_note: "同じ顧客の AirWork の求人に記録されているアカウントです。".into(),
            ..Account::default()
        },
        _ => blank(
            "この顧客の AirWork のアカウントが 2 つ以上あります。どれに載せるか決めてください。",
        ),
    }
}
/// 「12月24日」（日本時間）。
fn day(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at).map_or_else(
        |_| "日付不明".into(),
        |at| {
            (at.with_timezone(&Utc) + chrono::Duration::hours(9))
                .format("%-m月%-d日")
                .to_string()
        },
    )
}
/// 前の案の（決めた人, 日付, 確認の印）。画面に出すときと同じく、いまの中身と合う確認だけを確認とみなす。
fn decided(saved: &Saved) -> (String, String, Seen) {
    let shown = draft(saved.clone()).ok();
    match shown.and_then(|d| Some((d.confirmation?, d.confirmation_expired))) {
        Some((c, false)) => (c.by, day(&c.at), Seen::Confirmed),
        Some((c, true)) => (c.by, day(&c.at), Seen::Expired),
        None => (
            saved.updated_by.clone(),
            day(&saved.updated_at),
            Seen::Draft,
        ),
    }
}
/// AirWork の前の案のうち、値を引き継いでよいもの。いまのアカウントが決まらないときは、どれも使わない。
/// 職業紹介として載せる決まりで作った案は、紹介会社の連絡先が入っていることがあるので使わない。
fn usable(prior: &Saved, account: &Account) -> bool {
    prior.source.airwork_direct
        && !account.login_id.is_empty()
        && prior.account.login_id == account.login_id
}
/// 同じ顧客の、同じ媒体の前の案。新しい順。作り直すときは、いまの案も入る。
async fn priors(
    state: &AppState,
    medium: &str,
    listing_ids: &[String],
) -> Result<Vec<Saved>, ReadError> {
    run(
        state,
        format!(
            "SELECT {COLUMNS} FROM job_copy_transfer_drafts WHERE medium=?1 \
             AND source_listing_id IN (SELECT value FROM json_each(?2)) \
             ORDER BY updated_at DESC LIMIT {PRIORS_MAX}"
        ),
        vec![medium.into(), json!(listing_ids).to_string()],
    )
    .await
}
/// クライアントコードを、前の案（[`usable`] のもの）から引き継ぐ。確認済みの案を先に見る。
fn carry_client_code(account: &mut Account, priors: &[(Saved, (String, String, Seen))]) {
    let found = priors
        .iter()
        .filter(|(s, _)| !s.account.client_code.is_empty())
        .min_by_key(|(_, (_, _, seen))| *seen);
    if let Some((prior, (by, on, seen))) = found {
        let did = seen.did();
        account.client_code = prior.account.client_code.clone();
        account.login_note.push_str(&format!(
            "クライアントコードは前の案の値です（{by}さんが{on}に{did}）。"
        ));
    }
}

fn parse(row: &HashMap<String, Value>) -> Result<Saved, ReadError> {
    let text = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(unavailable)
    };
    Ok(Saved {
        medium: text("medium")?,
        source: serde_json::from_str(&text("source")?).map_err(|_| unavailable())?,
        values: serde_json::from_str(&text("field_values")?).map_err(|_| unavailable())?,
        account: serde_json::from_str(&text("account")?).map_err(|_| unavailable())?,
        confirmation: row
            .get("confirmation")
            .and_then(Value::as_str)
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| unavailable())?,
        created_by: text("created_by")?,
        created_at: text("created_at")?,
        updated_by: text("updated_by")?,
        updated_at: text("updated_at")?,
    })
}
/// SQL を 1 文だけ流す（書き込みは `RETURNING` で書けた行を受け取る）。
async fn rows(
    state: &AppState,
    sql: String,
    params: Vec<String>,
) -> Result<Vec<HashMap<String, Value>>, ReadError> {
    let audit = state.audit.clone().ok_or_else(unavailable)?;
    pending::blocking(&audit, move |db| {
        let params: Vec<&dyn crate::db::turso_http::ToSqlTurso> =
            params.iter().map(|p| p as _).collect();
        db.query(&sql, &params)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())
}
/// SQL を 1 文だけ流して、返ってきた案を読む。
async fn run(state: &AppState, sql: String, params: Vec<String>) -> Result<Vec<Saved>, ReadError> {
    rows(state, sql, params).await?.iter().map(parse).collect()
}
async fn load(state: &AppState, id: &str, medium: &str) -> Result<Saved, ReadError> {
    run(
        state,
        format!("SELECT {COLUMNS} FROM job_copy_transfer_drafts WHERE source_listing_id=?1 AND medium=?2"),
        vec![id.into(), medium.into()],
    )
    .await?
    .pop()
    .ok_or_else(|| err(StatusCode::NOT_FOUND, "transfer_draft_missing"))
}
fn draft(mut saved: Saved) -> Result<TransferDraft, ReadError> {
    // 作り済みの案も、いまの許可番号の設定で確かめる。変わっていれば要確認が増え、前の確認は合わなくなる。
    saved.source = saved.source.with_permit(permit());
    let account = core::needs_account(&saved.medium).then(|| saved.account.clone());
    let mut account_checks = Vec::new();
    if let Some(account) = &account {
        core::candidate::mind_account(&mut saved.source, &account.login_id);
        if account.client_code.is_empty() {
            account_checks.push(
                "クライアントコードは HubSpot から取れません。AirWork の画面で確かめて入れてください。"
                    .to_owned(),
            );
        }
        if account.login_id.is_empty() {
            account_checks.push(if account.login_note.is_empty() {
                "ログイン ID を入れてください。".into()
            } else {
                account.login_note.clone()
            });
        }
    }

    let ng = load_ng_rules().map_err(|_| unavailable())?;
    let fields =
        core::review(&saved.medium, &saved.source, &saved.values, &ng).ok_or_else(unavailable)?;
    let (medium_name, notes, files) = core::describe(&saved.medium).ok_or_else(unavailable)?;
    let mut draft = TransferDraft {
        source_findings: core::source_findings(&saved.medium, &saved.source),
        medium: saved.medium,
        medium_name,
        notes,
        files,
        source_listing_id: saved.source.listing_id,
        source_hrh_id: saved.source.hrh_id,
        source_name: saved.source.name,
        fields,
        account,
        account_checks,
        confirmation: None,
        confirmation_expired: false,
        source_customer: None,
        created_by: saved.created_by,
        created_at: saved.created_at,
        updated_by: saved.updated_by,
        updated_at: saved.updated_at,
    };
    // 保存のたびに確認は消すが、いまの中身（要確認の文も含む）とも必ず照らす。
    if let Some((record, customer)) = saved.confirmation {
        if core::content_hash(&draft, &customer, &record.by, &record.at) == record.content_hash {
            draft.confirmation_expired = core::confirmation_expired(&record.at, Utc::now());
            draft.confirmation = Some(record);
            draft.source_customer = draft.account.is_some().then_some(customer);
        }
    }
    Ok(draft)
}

/// 転載案の、直すまで確認済みにできない所（流れの見張り役の「掲載前の検査」が使う）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferStops {
    pub listing_id: String,
    pub medium_name: String,
    /// 「項目: 直す所」
    pub stops: Vec<String>,
}
/// 求人ごとの転載案の、直すまで止まる所。**読むだけ**。画面と同じ検査を通す。読めなければ Err（「案なし」と取り違えない）。
pub(crate) async fn stops_of(state: &AppState, ids: &[String]) -> Result<Vec<TransferStops>, ()> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let marks: Vec<String> = (1..=ids.len()).map(|i| format!("?{i}")).collect();
    run(
        state,
        format!(
            "SELECT {COLUMNS} FROM job_copy_transfer_drafts WHERE source_listing_id IN ({}) ORDER BY source_listing_id,medium",
            marks.join(",")
        ),
        ids.to_vec(),
    )
    .await
    .map_err(|_| ())?
    .into_iter()
    .filter(|s| known_medium(&s.medium).is_ok())
    .map(|s| {
        let d = draft(s).map_err(|_| ())?;
        Ok(TransferStops {
            listing_id: d.source_listing_id,
            medium_name: d.medium_name,
            stops: d
                .fields
                .iter()
                .flat_map(|f| f.stops.iter().map(|x| format!("{}: {x}", f.label)))
                .collect(),
        })
    })
    .collect()
}

async fn list(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Response, ReadError> {
    let me = tester_user(&state, &access, &session).await?.to_lowercase();
    valid_id(&id)?;
    let posts = posts::load(&state, &id).await?;
    let (live, live_company_unread) = match live_of(access.service.as_deref(), &id).await {
        Ok((live, unread)) => (Ok(live), unread),
        Err(()) => (Err(()), false),
    };
    let saved = run(
        &state,
        format!("SELECT {COLUMNS} FROM job_copy_transfer_drafts WHERE source_listing_id=?1"),
        vec![id],
    )
    .await?;
    let drafts = saved
        .into_iter()
        // 定義から外した媒体の古い案は出さない。
        .filter(|s| known_medium(&s.medium).is_ok())
        .map(draft)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json_no_store(TransferList {
        media: core::media()
            .into_iter()
            .map(|(id, name)| (id.into(), name.into()))
            .collect(),
        drafts,
        posts,
        me,
        live_unread: live.is_err(),
        live_company_unread,
        live: live.unwrap_or_default(),
    }))
}

type Live = Result<Vec<live::TransferLive>, ()>;
/// 元の求人 1 件の、転載先の媒体で公開中の求人と、同じ会社のほかの取引を見られなかったか。
async fn live_of(
    service: Option<&JobReadService>,
    id: &str,
) -> Result<(Vec<live::TransferLive>, bool), ()> {
    let service = service.ok_or(())?;
    let mut found = live::of(&service.hs, &[id.to_owned()]).await?;
    let list = found.media.remove(id).unwrap_or_default();
    Ok((list, found.company_unread.contains(id)))
}
/// もうその媒体に同じ求人が公開中なら、案を作らない (D321)。読めないときも作らない。
/// アイデム・ジモティーは HubSpot では分からないので止めない（画面に書く）。
fn stop_if_live(medium: &str, live: &Live) -> Result<(), ReadError> {
    if !live::SEEN_MEDIA.contains(&medium) {
        return Ok(());
    }
    match live {
        Err(()) => Err(err(StatusCode::BAD_GATEWAY, "transfer_live_unread")),
        Ok(list) if list.iter().any(|m| m.same && m.medium == medium) => Err(err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "transfer_already_live",
        )),
        Ok(_) => Ok(()),
    }
}

/// 元の求人を読んで案を作り、保存する (画面の「作る」と、掲載前の確認の後の用意で同じものを使う)。
/// すでに案があるのに `replaces` が合わなければ断る（手直しを消さない）。
async fn make(
    state: &AppState,
    service: &JobReadService,
    id: String,
    medium: String,
    actor: String,
    updated_by: Option<&str>,
    replaces: Option<String>,
) -> Result<Saved, ReadError> {
    let mut source = service.transfer_source(&id).await?;
    // 会社をたどれなくても案は作る。候補が減り、アカウントは人が入れる。
    let scope = service.transfer_scope(&id).await;
    if let Err(error) = &scope {
        tracing::warn!(code = error.1, "転載案: 元の求人の会社を読めない");
    }
    let mut account = if core::needs_account(&medium) {
        account_of(&scope)
    } else {
        Account::default()
    };
    let scope = scope.ok().flatten();
    // 会社が決まらないときは、この求人の前の案（作り直すとき）だけを使う。
    let own = [id.clone()];
    let ids = scope.as_ref().map_or(&own[..], |s| &s.listing_ids[..]);
    let mut saved = priors(state, &medium, ids).await?;
    // 自動で用意しただけの案の値は、人が決めた値ではないので引き継がない (人が確認した案は引き継ぐ)
    saved.retain(|s| s.updated_by != AUTO_BY || s.confirmation.is_some());
    if core::needs_account(&medium) {
        saved.retain(|s| usable(s, &account));
    }
    let saved: Vec<_> = saved
        .into_iter()
        .map(|s| {
            let decided = decided(&s);
            (s, decided)
        })
        .collect();
    carry_client_code(&mut account, &saved);
    let bodies = match &scope {
        Some(scope) if !account.login_id.is_empty() => service
            .posted_bodies(scope, &account.login_id)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(code = error.1, "転載案: 顧客の AirWork の求人を読めない");
                Vec::new()
            }),
        _ => Vec::new(),
    };
    let before: Vec<_> = saved
        .into_iter()
        .map(|(saved, (by, on, seen))| core::candidate::Prior {
            source: saved.source,
            values: saved.values,
            by,
            on,
            seen,
        })
        .collect();
    source.hints = Some(core::candidate::collect(&medium, &source, &bodies, &before));
    source.hints_login = account.login_id.clone();
    let values = core::initial_values(&medium, &source).ok_or_else(unavailable)?;
    let encode = |v: Value| v.to_string();
    let now = now();
    let updated_by = updated_by.map_or_else(|| actor.clone(), str::to_string);
    let mut params = vec![
        id,
        medium,
        encode(json!(source)),
        encode(json!(values)),
        actor,
        now,
        encode(json!(account)),
        updated_by,
    ];
    let on_conflict = match replaces {
        None => "DO NOTHING",
        Some(base) => {
            params.push(base);
            "DO UPDATE SET source=excluded.source,field_values=excluded.field_values,account=excluded.account,confirmation=NULL,created_by=excluded.created_by,created_at=excluded.created_at,updated_by=excluded.updated_by,updated_at=excluded.updated_at WHERE job_copy_transfer_drafts.updated_at=?9"
        }
    };
    let saved = run(
        state,
        format!(
            "INSERT INTO job_copy_transfer_drafts(source_listing_id,medium,source,field_values,created_by,created_at,updated_by,updated_at,account) \
             VALUES(?1,?2,?3,?4,?5,?6,?8,?6,?7) ON CONFLICT(source_listing_id,medium) {on_conflict} RETURNING {COLUMNS}"
        ),
        params,
    )
    .await?
    .pop()
    .ok_or_else(conflict)?;
    Ok(saved)
}

/// 自動で用意した案の「最後に保存した人」。人が保存・確認するまで、確認の数に入れない・前の案として引き継がない
pub(crate) const AUTO_BY: &str = "自動で用意（掲載前の確認の後）";
/// 掲載前の確認で見た原稿 (保存してある求人の案) が、まだ HubSpot の本文に入っていない
pub(crate) const DRAFT_NOT_IN_BODY: &str = "draft_not_in_body";

/// 掲載前の確認が OK になった求人の転載案を、まだ無い媒体の分だけ用意する (A30)。
/// 作るのは画面の「作る」と同じ案 (確認はまだ)。すでにある媒体は触らない。媒体には入れない・公開しない。
/// 確認した原稿 (保存してある求人の案) がまだ本文に入っていなければ、古い本文から作らないよう、どれも作らない。
/// 同じ求人がもう公開中の媒体・公開中の求人を読めなかった媒体の分も作らない ([`stop_if_live`])。
/// 返すのは (媒体, 作った・すでにあった・作れなかった)。
pub(crate) async fn prepare_all(
    state: &AppState,
    service: &JobReadService,
    id: &str,
    actor: &str,
) -> Vec<(&'static str, Result<bool, &'static str>)> {
    let mut out = Vec::new();
    if valid_id(id).is_err() || state.audit.is_none() {
        return out;
    }
    let checked = service
        .batch(
            "0-420",
            &[id.to_owned()],
            &["hrh_kyuujinhyou_honbun", crate::job_gen::drafts::FACTS],
        )
        .await
        .and_then(|r| {
            r.into_iter()
                .next()
                .ok_or_else(|| err(StatusCode::NOT_FOUND, "not_found"))
        });
    let stop = match &checked {
        Ok(r) => crate::flow::drafts::prepublish_check::saved_draft_not_in_body(
            r.value(crate::job_gen::drafts::FACTS).unwrap_or(""),
            r.value("hrh_kyuujinhyou_honbun").unwrap_or(""),
        )
        .then_some(DRAFT_NOT_IN_BODY),
        Err(ReadError(_, code)) => Some(*code),
    };
    if let Some(code) = stop {
        return core::media().iter().map(|(m, _)| (*m, Err(code))).collect();
    }
    let live = live_of(Some(service), id).await.map(|f| f.0);
    for (medium, _) in core::media() {
        if let Err(ReadError(_, code)) = stop_if_live(medium, &live) {
            out.push((medium, Err(code)));
            continue;
        }
        let got = make(
            state,
            service,
            id.to_string(),
            medium.to_string(),
            actor.to_lowercase(),
            Some(AUTO_BY),
            None,
        )
        .await;
        out.push((
            medium,
            match got {
                Ok(_) => Ok(true),
                // 前からある案 (人が作った・直した案) はそのまま
                Err(ReadError(StatusCode::CONFLICT, _)) => Ok(false),
                Err(ReadError(_, code)) => Err(code),
            },
        ));
    }
    out
}

/// 元の求人を読んで案を作り、保存する (画面の「作る」)。
async fn create(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path((id, medium)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<CreateBody>,
) -> Result<Response, ReadError> {
    let actor = tester_user(&state, &access, &session).await?.to_lowercase();
    valid_id(&id)?;
    known_medium(&medium)?;
    csrf(&headers)?;
    if state.audit.is_none() {
        return Err(unavailable());
    }
    let service = access.service.as_ref().ok_or(ReadError(
        StatusCode::SERVICE_UNAVAILABLE,
        "hubspot_not_configured",
    ))?;
    if live::SEEN_MEDIA.contains(&medium.as_str()) {
        stop_if_live(&medium, &live_of(Some(service), &id).await.map(|f| f.0))?;
    }
    let saved = make(&state, service, id, medium, actor, None, body.replaces).await?;
    Ok(json_no_store(draft(saved)?))
}

async fn save(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path((id, medium)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<SaveBody>,
) -> Result<Response, ReadError> {
    let actor = tester_user(&state, &access, &session).await?.to_lowercase();
    valid_id(&id)?;
    known_medium(&medium)?;
    csrf(&headers)?;
    if !core::known_keys(&medium, &body.values) {
        return Err(err(StatusCode::BAD_REQUEST, "transfer_field_unknown"));
    }
    if body
        .values
        .values()
        .any(|v| v.chars().count() > VALUE_MAX || v.contains('\0'))
    {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "transfer_value_too_large",
        ));
    }
    let account = body.account.unwrap_or_default();
    let account = Account {
        client_code: account.client_code.trim().into(),
        login_id: account.login_id.trim().into(),
        login_note: account.login_note,
    };
    if [&account.client_code, &account.login_id, &account.login_note]
        .iter()
        .any(|v| v.chars().count() > 300 || v.contains(char::is_control))
    {
        return Err(err(StatusCode::BAD_REQUEST, "transfer_account_invalid"));
    }
    // 中身が変わるので、前の確認は消す。
    let saved = run(
        &state,
        format!(
            "UPDATE job_copy_transfer_drafts SET field_values=?1,updated_by=?2,updated_at=?3,account=?7,confirmation=NULL \
             WHERE source_listing_id=?4 AND medium=?5 AND updated_at=?6 RETURNING {COLUMNS}"
        ),
        vec![
            json!(body.values).to_string(),
            actor,
            now(),
            id,
 medium,
 body.base,
 json!(account).to_string(),
 ],
    )
    .await?
    .pop()
    .ok_or_else(conflict)?;
    Ok(json_no_store(draft(saved)?))
}

async fn file(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path((id, medium, format)): Path<(String, String, String)>,
    Query(query): Query<posts::SeenQuery>,
) -> Result<Response, ReadError> {
    let actor = tester_user(&state, &access, &session).await?.to_lowercase();
    valid_id(&id)?;
    known_medium(&medium)?;
    let saved = load(&state, &id, &medium).await?;
    // 途中の案を人が見るための表。媒体には取り込めない形で、「未確認」と書いて出す。
    if format == PREVIEW {
        let file = core::preview(&draft(saved)?);
        return attachment(&id, &medium, file);
    }
    if format == HANDOFF && !core::needs_account(&medium) {
        return Err(err(StatusCode::NOT_FOUND, "transfer_file_unavailable"));
    }
    // 媒体に入れるものは、確認済みで、元の求人も変わっていないときだけ出す。
    let source = saved.source.clone();
    let draft = confirmed(saved)?;
    // もう入れた記録があれば、それを見たと印を付けた人にだけ出す（二重に入れないため）。
    if let Some(noticed) = posts::notice(&state, &id, &medium, &actor, &query).await? {
        return Ok(noticed);
    }
    if let Some(changed) = source_changed(&access, &source).await? {
        return Ok(changed);
    }
    if format == HANDOFF {
        return handoff(&draft);
    }
    let values: Row = draft.fields.into_iter().map(|f| (f.key, f.value)).collect();
    if format == COPY {
        return Ok(json_no_store(
            json!({ "values": values, "entries": core::entries(&medium, &values) }),
        ));
    }
    attachment(&id, &medium, core::export(&medium, &format, &values))
}
fn attachment(
    id: &str,
    medium: &str,
    file: anyhow::Result<core::File>,
) -> Result<Response, ReadError> {
    let file = file.map_err(|error| {
        tracing::warn!(%error, medium, "転載案を書き出せない");
        err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "transfer_file_unavailable",
        )
    })?;
    // 元の求人の番号をファイル名に入れ、どの求人の案かを分かるようにする。
    let (stem, ext) = file.name.rsplit_once('.').unwrap_or((&file.name, "dat"));
    let name = format!("{stem}_from_{id}.{ext}");
    // 日本語の名前は filename* で渡す。読めない相手のための名前にも、確認前だと分かる語を残す。
    let ascii = name.replace("未確認", "unconfirmed");
    Ok((
        [
            (header::CONTENT_TYPE, file.mime.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
                    urlencoding::encode(&name)
                ),
            ),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        file.bytes,
    )
        .into_response())
}

/// 元の求人を読み直し、案を作ったときと違えば、違いを添えて断る。同じなら None。
async fn source_changed(access: &Access, before: &Source) -> Result<Option<Response>, ReadError> {
    let service = access.service.as_ref().ok_or(ReadError(
        StatusCode::SERVICE_UNAVAILABLE,
        "hubspot_not_configured",
    ))?;
    let now = service.transfer_source(&before.listing_id).await?;
    let changes = core::source_changes(before, &now);
    Ok((!changes.is_empty()).then(|| {
        (
            StatusCode::CONFLICT,
            json_no_store(json!({"code": "transfer_source_changed", "changes": changes})),
        )
            .into_response()
    }))
}

/// 宛先が元の求人の顧客のものだと確かめる。確かめられない案は、確認済みにしない。
async fn customer_of(access: &Access, id: &str, account: &Account) -> Result<Customer, ReadError> {
    let refuse = |code| err(StatusCode::UNPROCESSABLE_ENTITY, code);
    let service = access.service.as_ref().ok_or(ReadError(
        StatusCode::SERVICE_UNAVAILABLE,
        "hubspot_not_configured",
    ))?;
    let customer = service
        .transfer_customer(id)
        .await?
        .ok_or_else(|| refuse("transfer_customer_unknown"))?;
    if !customer
        .airwork
        .iter()
        .any(|a| a.login_id == account.login_id)
    {
        return Err(refuse("transfer_account_mismatch"));
    }
    Ok(customer)
}

/// 人が確認した記録を残す。必ず書く項目の空欄・使えない表現などが残る案、
/// 要確認のどれかを人が見ていない案、元の求人が変わった案は、確認済みにしない。
async fn confirm(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path((id, medium)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<ConfirmBody>,
) -> Result<Response, ReadError> {
    let actor = tester_user(&state, &access, &session).await?.to_lowercase();
    valid_id(&id)?;
    known_medium(&medium)?;
    csrf(&headers)?;
    let refuse = |code| err(StatusCode::UNPROCESSABLE_ENTITY, code);
    let saved = load(&state, &id, &medium).await?;
    let source = saved.source.clone();
    let draft_now = draft(saved)?;
    if draft_now.updated_at != body.base {
        return Err(conflict());
    }
    if let Some(account) = &draft_now.account {
        if account.client_code.is_empty() || account.login_id.is_empty() {
            return Err(refuse("transfer_account_missing"));
        }
    }
    if core::must_fix(&draft_now) {
        return Err(refuse("transfer_must_fix"));
    }
    if !core::all_seen(&draft_now, &body.seen) {
        return Err(refuse("transfer_unseen"));
    }
    if let Some(changed) = source_changed(&access, &source).await? {
        return Ok(changed);
    }
    let customer = match &draft_now.account {
        Some(account) => customer_of(&access, &id, account).await?,
        // アカウントを決めない媒体には、照らす顧客が無い。
        None => Customer {
            company_id: String::new(),
            airwork: Vec::new(),
        },
    };
    let at = now();
    let record = Confirmation {
        content_hash: core::content_hash(&draft_now, &customer, &actor, &at),
        by: actor,
        at,
    };
    // 読んでから書くまでに誰かが保存していたら、その中身を確認したことにしない。
    let saved = run(
        &state,
        format!(
            "UPDATE job_copy_transfer_drafts SET confirmation=?1 \
             WHERE source_listing_id=?2 AND medium=?3 AND updated_at=?4 RETURNING {COLUMNS}"
        ),
        vec![json!((record, customer)).to_string(), id, medium, body.base],
    )
    .await?
    .pop()
    .ok_or_else(conflict)?;
    Ok(json_no_store(draft(saved)?))
}

/// いまの中身が確認されていて、期限も切れていない案。
fn confirmed(saved: Saved) -> Result<TransferDraft, ReadError> {
    let draft = draft(saved)?;
    if draft.confirmation.is_none() {
        return Err(err(StatusCode::CONFLICT, "transfer_not_confirmed"));
    }
    if draft.confirmation_expired {
        return Err(err(StatusCode::CONFLICT, "transfer_confirmation_expired"));
    }
    // 決まりが厳しくなる前の確認で、直す所の残る案を出さない。
    if core::must_fix(&draft) {
        return Err(err(StatusCode::CONFLICT, "transfer_must_fix"));
    }
    Ok(draft)
}
/// 転載作業の部品へ渡すファイル（[`confirmed`] を通った案だけ）。
fn handoff(draft: &TransferDraft) -> Result<Response, ReadError> {
    let (Some(account), Some(confirmed)) = (&draft.account, &draft.confirmation) else {
        return Err(err(StatusCode::CONFLICT, "transfer_not_confirmed"));
    };
    let name = format!(
        "{}_handoff_from_{}.json",
        draft.medium, draft.source_listing_id
    );
    let body = json!({
        "format": core::HANDOFF_FORMAT,
        "items": [{
            "account": {"client_code": account.client_code, "login_id": account.login_id},
            "confirmed": {"by": confirmed.by, "at": confirmed.at, "content_hash": confirmed.content_hash},
            "draft": draft,
        }],
    });
    Ok((
        [
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        Json(body),
    )
        .into_response())
}

/// 文章 1 つを短くした案を返す。保存はしない（画面に入れて、人が確かめてから保存する）。
async fn shorten(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path((id, medium)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<ShortenBody>,
) -> Result<Response, ReadError> {
    tester_user(&state, &access, &session).await?;
    valid_id(&id)?;
    csrf(&headers)?;
    // 事実の項目は AI に渡さない。
    if !core::can_shorten(&medium, &body.key) {
        return Err(err(StatusCode::BAD_REQUEST, "transfer_field_fixed"));
    }
    let length = body.text.chars().count();
    if !(10..=10_000).contains(&body.max_chars) || length <= body.max_chars || length > 20_000 {
        return Err(err(StatusCode::BAD_REQUEST, "transfer_length_invalid"));
    }
    let ng = load_ng_rules().map_err(|_| unavailable())?;
    let result = tokio::time::timeout(
        SHORTEN_LIMIT,
        core::shorten_with_minimax(&body.text, body.max_chars, &ng),
    )
    .await
    .map_err(|_| err(StatusCode::GATEWAY_TIMEOUT, "transfer_shorten_failed"))?
    .ok_or_else(|| {
        err(
            StatusCode::SERVICE_UNAVAILABLE,
            "transfer_shorten_unavailable",
        )
    })?;
    Ok(json_no_store(match result {
        // 入れる前に、数字や条件の言葉の増減を見せる。
        Ok(text) => json!({ "issues": core::change_notes(&body.text, &text), "text": text }),
        Err(issues) => json!({ "text": null, "issues": issues }),
    }))
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
