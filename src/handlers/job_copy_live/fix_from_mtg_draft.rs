//! MTG の修正案のうち、人が OK にした直しを、求人の下書き（案件管理の「手で直した案」）に入れる。
//!
//! 1. `POST /api/fix-from-mtg/draft/preview` 入れる前に、どの欄が何から何に変わるかと、今の下書き（だれの・いつの）を返す。
//! 2. `POST /api/fix-from-mtg/draft` 確かめた内容で保存する。保存は既存の道（`drafts::save_manual_stamped`）だけを使う。
//!
//! 決まり:
//! - 新しい保存先・HubSpot の項目は作らない。媒体への公開・送信にはつながない（下書きの保存だけ）。
//! - 書き込みの設定（`JOB_COPY_DRAFT_WRITES_ENABLED` と許可リスト）・速さの上限・無効化の確かめは、手で直した案の保存と同じ。
//! - 使えるのはテスターのうち、その案件の担当コンサルと管理者だけ（`/api/fix-from-mtg/run` と同じ判定）。
//! - 掲載中の文が、案を作ったときの文（画面が送る `before`）から変わっていれば止める（409 `listing_changed`）。
//! - 今の下書きがあるときは、その上に重ねるか、掲載中の文から作って置き換えるかを人が選ぶ。どちらも初めから選ばない。
//!   確かめたあとにほかの人が保存していれば 409 をそのまま返し、自動でやり直さない。
//! - OK にした直しが 1 つでも当てられなければ、何も入れない（一部だけの下書きを作らない）。
//!   「すでに入っている」は、掲載中の文のその欄に直しを当てた結果が、今の下書きのその欄と同じときだけ（分けて見せ、入れ直さない）。
//!   違うときに直す元が無い直しは「当てられない」として止め、その欄の今の全文を見せる。
//! - 同じ操作の番号がもう受け付けられていれば、今の下書きと比べる前にその結果を返す（2 回目は保存しない）。
//! - 今の下書きに値があるのに読めないときは、上書きさせずに止める（409 `draft_unreadable`）。
//! - 今の下書きの上に重ねるとき、番号の 3 項目（求人id・店舗id・職種id）だけは掲載中の値にする
//!   （求人票の作成で作った案は空のため。保存の処理は掲載中の番号と同じことを求める）。
//! - HubSpot の下書きに足すのは、作った人のメールと MTG の日付だけ。MTG の番号・引用は監査の記録（管理者だけ）に残す。
//! - 今回は HRハッカーの求人だけ。AirWork の求人は 422 `airwork_not_supported`（画面はファイルを使う道を示す）。
use super::super::drafts::{self as draft_store, ManualStamp, Writes};
use super::super::manual_edit;
use super::core;
use super::{allow, deal_meetings, require_deal_access, FixMeeting, HandoffChange};
use super::{listings, valid_id, Access, AppState, ReadError, Session};
use crate::job_gen::drafts::{self, DraftOperationStatus, DraftSnapshot, ManualDraftRequest};
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};
use ts_rs::TS;

/// 1 回に入れる直しの上限（`handoff` と同じ）。
const MAX_CHANGES: usize = 40;
/// 監査の記録に残す引用の上限。
const MAX_QUOTES: usize = 80;
const QUOTE_CHARS: usize = 300;

/// 変わる欄 1 つ。
#[derive(Debug, Clone, Serialize, PartialEq, TS)]
pub struct FixDraftDiff {
    pub field: String,
    pub before: String,
    pub after: String,
}
/// 当てられなかった直し（直す元が無い・当てても変わらない）、または「すでに入っている」直し。
/// 当てられない直しが 1 つでもあれば入れられない。
#[derive(Debug, Clone, Serialize, PartialEq, TS)]
pub struct FixDraftNotApplied {
    pub field: String,
    pub replace_from: String,
    pub replace_to: String,
    /// その欄の今の全文（重ねるときは今の下書き、掲載中の文から作るときは掲載中の文）。
    pub now: String,
}
/// 直す元の文が、その欄に 2 か所以上ある直し（最初の 1 か所だけが変わる）。
#[derive(Debug, Clone, Serialize, PartialEq, TS)]
pub struct FixDraftRepeated {
    pub field: String,
    pub text: String,
    pub count: u32,
}
/// 入れ方 1 つ（掲載中の文から作る／今の下書きの上に重ねる）で、どう変わるか。
#[derive(Debug, Clone, Serialize, TS)]
pub struct FixDraftOption {
    pub changes: Vec<FixDraftDiff>,
    pub not_applied: Vec<FixDraftNotApplied>,
    /// もう入っている直し（掲載中の文にその欄の直しを当てた結果が、その欄の今の文と同じ）。当てられない扱いにはしない。
    pub already: Vec<FixDraftNotApplied>,
    /// 直す元の文が、その欄に 2 か所以上ある直し。
    pub repeated: Vec<FixDraftRepeated>,
    /// 保存のときに同じ中身かを確かめるための値（画面はそのまま送り返す）。
    pub preview_hash: String,
}
/// 今の下書き。
#[derive(Debug, Clone, Serialize, TS)]
pub struct FixDraftCurrent {
    pub draft_id: String,
    pub created_at: String,
    /// 作った人。MTG の修正案から入れた下書きにだけある（無ければ画面は「作った人は不明」）。
    pub author: Option<String>,
    /// MTG の修正案から入れた下書きの、元にした MTG の日付。
    pub mtg_date: Option<String>,
    /// 画面で手直しした案か（そうでなければ求人票の作成で作った案）。
    pub manual: bool,
    /// 確認状態（pending / adopted / rejected）。
    pub review_status: String,
    /// 今の下書きにだけある直しの欄（掲載中の文と違う欄）。置き換えると下書きからは消える（過去の案には残る）。
    pub only_in_draft: Vec<String>,
    /// この下書きの上に重ねたときの変わり方。
    pub on_draft: FixDraftOption,
}
#[derive(Debug, Clone, Serialize, TS)]
pub struct FixDraftPreview {
    pub listing_id: String,
    pub listing_title: String,
    /// 保存のときに送り返す、今の下書きの版。
    pub draft_revision: String,
    /// 下書きを保存できる設定か（書き込みの設定が止まっていれば false）。
    pub can_write: bool,
    /// 掲載中の文から作ったときの変わり方。今の下書きがあれば、それを置き換える。
    pub published: FixDraftOption,
    pub current: Option<FixDraftCurrent>,
}
#[derive(Debug, Clone, Serialize, TS)]
pub struct FixDraftResult {
    /// saved = 入った / pending = HubSpot への反映を確かめている途中（入ったかはまだ分からない） / failed = 入らなかった。
    pub status: String,
    pub code: String,
    pub operation_id: String,
    pub listing_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PreviewBody {
    deal_id: String,
    listing_id: String,
    meeting_uuid: String,
    changes: Vec<HandoffChange>,
}
/// 監査の記録に残す引用（画面が OK にした案に出ていたもの）。
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct QuoteRef {
    field: String,
    n: u32,
    at: String,
    text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveBody {
    deal_id: String,
    listing_id: String,
    meeting_uuid: String,
    changes: Vec<HandoffChange>,
    /// "published"（掲載中の文から作る）か "draft"（今の下書きの上に重ねる）。
    base: String,
    /// "draft" なら重ねる下書き、"published" なら置き換わる今の下書き（無ければ null）。
    draft_id: Option<String>,
    base_revision: String,
    preview_hash: String,
    operation_id: String,
    #[serde(default)]
    quotes: Vec<QuoteRef>,
}

/// 掲載中の文から作る（`Published`）か、今の下書きの上に重ねる（`Draft`）か。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Base<'a> {
    Published,
    Draft(&'a str),
}
impl Base<'_> {
    fn key(&self) -> String {
        match self {
            Base::Published => "published".into(),
            Base::Draft(id) => format!("draft:{id}"),
        }
    }
}

/// 掲載中の文が、案を作ったときの文から変わっていないか（`handoff` と同じく前後の空白は見ない）。
pub(super) fn check_published(
    published: &BTreeMap<String, String>,
    changes: &[HandoffChange],
) -> Result<(), ReadError> {
    for c in changes {
        let Some(now) = published
            .get(&c.field)
            .filter(|_| core::editable_hrh_column(&c.field))
        else {
            return Err(ReadError(StatusCode::BAD_REQUEST, "field_unknown"));
        };
        if now.trim() != c.before.trim() {
            return Err(ReadError(StatusCode::CONFLICT, "listing_changed"));
        }
    }
    Ok(())
}

/// `base_row` に OK にした直しを順に当てる。同じ欄は送った順に重ねる（`handoff` と同じ）。
/// 返すのは直したあとの全欄と、画面に見せる変わり方。
///
/// 「すでに入っている」は、掲載中の文（`published`）のその欄に、その欄の直しを全部当てた結果が、
/// `base_row` のその欄と同じときだけ。違うときに直す元が無い・当てても変わらない直しは「当てられない」として止める
/// （直したあとの文がほかの所に出てくるだけでは、入っているとはみなさない）。
pub(super) fn plan(
    base_row: &BTreeMap<String, String>,
    published: &BTreeMap<String, String>,
    base: Base<'_>,
    changes: &[HandoffChange],
) -> Result<(BTreeMap<String, String>, FixDraftOption), ReadError> {
    let mut fields: Vec<(&str, Vec<&HandoffChange>)> = Vec::new();
    for c in changes {
        if !core::editable_hrh_column(&c.field) || !base_row.contains_key(&c.field) {
            return Err(ReadError(StatusCode::BAD_REQUEST, "field_unknown"));
        }
        match fields.iter_mut().find(|(f, _)| *f == c.field) {
            Some((_, list)) => list.push(c),
            None => fields.push((c.field.as_str(), vec![c])),
        }
    }
    let mut not_applied = Vec::new();
    let mut already = Vec::new();
    let mut repeated = Vec::new();
    let mut row = base_row.clone();
    let mut diffs = Vec::new();
    for (field, list) in fields {
        let now = base_row
            .get(field)
            .map(|v| v.trim())
            .unwrap_or("")
            .to_owned();
        let item = |c: &HandoffChange| FixDraftNotApplied {
            field: c.field.clone(),
            replace_from: c.replace_from.clone(),
            replace_to: c.replace_to.clone(),
            now: now.clone(),
        };
        let from_published = list.iter().try_fold(
            published
                .get(field)
                .map(|v| v.trim())
                .unwrap_or("")
                .to_owned(),
            |text, c| core::apply(&text, &c.replace_from, &c.replace_to),
        );
        if from_published.as_deref() == Some(now.as_str()) {
            already.extend(list.iter().map(|c| item(c)));
            continue;
        }
        let mut text = now.clone();
        for c in list {
            if !c.replace_from.trim().is_empty() {
                let count = text.matches(c.replace_from.as_str()).count();
                if count > 1 {
                    repeated.push(FixDraftRepeated {
                        field: c.field.clone(),
                        text: c.replace_from.clone(),
                        count: count as u32,
                    });
                }
            }
            match core::apply(&text, &c.replace_from, &c.replace_to) {
                Some(after) if after != text => text = after,
                _ => not_applied.push(item(c)),
            }
        }
        if text != now {
            row.insert(field.to_owned(), text.clone());
            diffs.push(FixDraftDiff {
                field: field.to_owned(),
                before: now,
                after: text,
            });
        }
    }
    let preview_hash = drafts::hash(
        &json!({"base": base.key(), "changes": &diffs, "not_applied": &not_applied, "already": &already})
            .to_string(),
    );
    Ok((
        row,
        FixDraftOption {
            changes: diffs,
            not_applied,
            already,
            repeated,
            preview_hash,
        },
    ))
}

/// 下書きの理由（HubSpot に入り、案件管理の画面に出る）。MTG の日付と直した欄の名前だけで、件名・引用は入れない。
pub(super) fn reason(mtg_date: &str, diffs: &[FixDraftDiff]) -> String {
    let fields: Vec<&str> = diffs.iter().map(|d| d.field.as_str()).collect();
    let text = format!(
        "MTG（{mtg_date}）で決まったことから直す: {}",
        fields.join("・")
    );
    text.chars().take(2000).collect()
}

/// 今の下書き。値があるのに読めないときは、黙って「無い」にせず止める（上書きで消す道にしない）。
fn current_draft(
    properties: &BTreeMap<String, Option<String>>,
) -> Result<Option<DraftSnapshot>, ReadError> {
    let Some(raw) = properties
        .get(drafts::FACTS)
        .and_then(|v| v.as_deref())
        .filter(|v| !v.trim().is_empty())
    else {
        return Ok(None);
    };
    serde_json::from_str::<DraftSnapshot>(raw)
        .ok()
        .filter(DraftSnapshot::valid)
        .map(Some)
        .ok_or(ReadError(StatusCode::CONFLICT, "draft_unreadable"))
}

/// 番号の 3 項目。下書きに重ねるときも掲載中の値にする（求人票の作成で作った案は空のため）。
const ID_COLUMNS: [&str; 3] = ["求人id", "店舗id", "職種id"];

/// 今の下書きの上に重ねるときの元の行。番号の 3 項目だけ掲載中の値にする。
pub(super) fn stack_row(
    draft: &BTreeMap<String, String>,
    published: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut row = draft.clone();
    for k in ID_COLUMNS {
        row.insert(k.into(), published.get(k).cloned().unwrap_or_default());
    }
    row
}

/// 今の下書きにだけある直しの欄（掲載中の文と違う、直せる欄）。並びは HRハッカーの列の順。
pub(super) fn only_in_draft(
    draft: &BTreeMap<String, String>,
    published: &BTreeMap<String, String>,
) -> Vec<String> {
    crate::job_gen::hrhacker::HRHACKER_COLUMNS
        .iter()
        .filter(|k| core::editable_hrh_column(k))
        .filter(|k| {
            let a = draft.get(**k).map(|v| v.trim()).unwrap_or("");
            let b = published.get(**k).map(|v| v.trim()).unwrap_or("");
            a != b
        })
        .map(|k| (*k).to_owned())
        .collect()
}

fn review_label(d: &DraftSnapshot) -> String {
    serde_json::to_value(d.review_status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

struct Loaded {
    email: String,
    meeting: FixMeeting,
    properties: BTreeMap<String, Option<String>>,
    published: BTreeMap<String, String>,
    published_body: String,
}

/// 認可（テスター・担当と管理者）・求人が取引のものか・MTG が取引のものかを確かめ、求人の今の値を読む。
#[allow(clippy::too_many_arguments)]
async fn load(
    state: &AppState,
    access: &Access,
    session: &Session,
    headers: &HeaderMap,
    deal: &str,
    listing: &str,
    meeting_uuid: &str,
    changes: &[HandoffChange],
) -> Result<Loaded, ReadError> {
    let email = allow(state, access, session, headers).await?;
    valid_id(deal)?;
    valid_id(listing)?;
    if changes.is_empty() || changes.len() > MAX_CHANGES {
        return Err(ReadError(StatusCode::BAD_REQUEST, "changes_invalid"));
    }
    let service = listings::service(access)?;
    require_deal_access(state, service, deal, &email).await?;
    let deals_of = service
        .association_map("0-420", &[listing.to_owned()], "deals")
        .await?;
    if !deals_of
        .get(listing)
        .is_some_and(|d| d.iter().any(|x| x == deal))
    {
        return Err(ReadError(StatusCode::FORBIDDEN, "listing_not_in_deal"));
    }
    let meeting = deal_meetings(deal)
        .await?
        .into_iter()
        .find(|m| m.uuid == meeting_uuid)
        .ok_or(ReadError(StatusCode::NOT_FOUND, "mtg_not_in_deal"))?;
    let properties = draft_store::current(service, listing)
        .await
        .map_err(super::super::client_error)?;
    let has = |p: &str| {
        properties
            .get(p)
            .and_then(|v| v.as_deref())
            .is_some_and(|v| !v.trim().is_empty())
    };
    if has("id_airwork") && !has("id_hrhakkaa") {
        return Err(ReadError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "airwork_not_supported",
        ));
    }
    if !draft_store::known_listing(&properties) {
        return Err(ReadError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "listing_media_unknown",
        ));
    }
    let published_body = manual_edit::published(&properties)
        .ok_or(ReadError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "listing_body_missing",
        ))?
        .to_owned();
    let published = manual_edit::current_row(&properties).ok_or(ReadError(
        StatusCode::UNPROCESSABLE_ENTITY,
        "listing_body_missing",
    ))?;
    check_published(&published, changes)?;
    Ok(Loaded {
        email,
        meeting,
        properties,
        published,
        published_body,
    })
}

pub(super) async fn preview(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Extension(writes): Extension<Writes>,
    session: Session,
    headers: HeaderMap,
    Json(body): Json<PreviewBody>,
) -> Result<Response, ReadError> {
    let l = load(
        &state,
        &access,
        &session,
        &headers,
        &body.deal_id,
        &body.listing_id,
        &body.meeting_uuid,
        &body.changes,
    )
    .await?;
    let (_, published) = plan(&l.published, &l.published, Base::Published, &body.changes)?;
    let current = match current_draft(&l.properties)? {
        Some(d) => {
            let base_row = stack_row(&d.row, &l.published);
            let (_, on_draft) = plan(
                &base_row,
                &l.published,
                Base::Draft(&d.draft_id),
                &body.changes,
            )?;
            let edit = d.manual_edit.as_ref();
            Some(FixDraftCurrent {
                draft_id: d.draft_id.clone(),
                created_at: d.created_at.clone(),
                author: edit.and_then(|e| e.author.clone()),
                mtg_date: edit.and_then(|e| e.mtg_date.clone()),
                manual: edit.is_some(),
                review_status: review_label(&d),
                only_in_draft: only_in_draft(&d.row, &l.published),
                on_draft,
            })
        }
        None => None,
    };
    let out = FixDraftPreview {
        listing_id: body.listing_id.clone(),
        listing_title: l
            .properties
            .get("hs_name")
            .and_then(|v| v.clone())
            .unwrap_or_default(),
        draft_revision: drafts::revision(&l.properties),
        can_write: state.audit.is_some() && writes.allows(&body.listing_id),
        published,
        current,
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(out)).into_response())
}

pub(super) async fn save(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Extension(writes): Extension<Writes>,
    session: Session,
    headers: HeaderMap,
    Json(body): Json<SaveBody>,
) -> Result<Response, ReadError> {
    let l = load(
        &state,
        &access,
        &session,
        &headers,
        &body.deal_id,
        &body.listing_id,
        &body.meeting_uuid,
        &body.changes,
    )
    .await?;
    if body.quotes.len() > MAX_QUOTES {
        return Err(ReadError(StatusCode::BAD_REQUEST, "quotes_invalid"));
    }
    // 同じ操作の 2 回目（応答が返らず、もう一度押した、など）。今の下書きと比べる前に見る。
    // 1 回目で下書きが変わっていても「ほかの人が保存した」にしない。記録は足さない。
    if let Some(res) =
        draft_store::accepted_from_mtg(&state, &l.email, &body.listing_id, &body.operation_id)
            .await?
    {
        return Ok(result_response(res, body.listing_id));
    }
    let current = current_draft(&l.properties)?;
    let current_id = current.as_ref().map(|d| d.draft_id.as_str());
    // 確かめたときの今の下書きと違えば止める（だれの案が置き換わるか・どれに重ねるかを、人が見たものに限る）
    if body.draft_id.as_deref() != current_id {
        return Err(ReadError(StatusCode::CONFLICT, "draft_changed"));
    }
    if drafts::revision(&l.properties) != body.base_revision {
        return Err(ReadError(StatusCode::CONFLICT, "draft_conflict"));
    }
    let (base, base_row, base_body_hash, base_draft_id) = match (body.base.as_str(), &current) {
        ("published", _) => (
            Base::Published,
            l.published.clone(),
            drafts::hash(&l.published_body),
            None,
        ),
        // 確かめの値（base_body_hash）は今の下書きそのもので作り、入れる行は番号だけ掲載中の値にする
        ("draft", Some(d)) => (
            Base::Draft(&d.draft_id),
            stack_row(&d.row, &l.published),
            drafts::hash(&drafts::compose_body(&d.row)),
            Some(d.draft_id.clone()),
        ),
        ("draft", None) => return Err(ReadError(StatusCode::CONFLICT, "draft_changed")),
        _ => return Err(ReadError(StatusCode::BAD_REQUEST, "base_invalid")),
    };
    let (row, option) = plan(&base_row, &l.published, base, &body.changes)?;
    if !option.not_applied.is_empty() {
        return Err(ReadError(StatusCode::CONFLICT, "change_not_applicable"));
    }
    if option.changes.is_empty() {
        return Err(ReadError(StatusCode::CONFLICT, "already_applied"));
    }
    if option.preview_hash != body.preview_hash {
        return Err(ReadError(StatusCode::CONFLICT, "preview_changed"));
    }
    let req = ManualDraftRequest {
        operation_id: body.operation_id.clone(),
        base_revision: body.base_revision.clone(),
        base_body_hash,
        base_draft_id: base_draft_id.clone(),
        row,
        reason: reason(&l.meeting.date, &option.changes),
    };
    // だれが・いつ・どの MTG の引用を元に入れたか（管理者だけが見る監査の記録。HubSpot には入れない）
    let quotes: Vec<_> = body
        .quotes
        .iter()
        .map(|q| {
            json!({
                "field": q.field.chars().take(60).collect::<String>(),
                "n": q.n,
                "at": q.at.chars().take(12).collect::<String>(),
                "text": q.text.chars().take(QUOTE_CHARS).collect::<String>(),
            })
        })
        .collect();
    let meta = |status: &str, code: &str| {
        json!({
            "by": l.email,
            "deal_id": body.deal_id,
            "meeting_uuid": l.meeting.uuid,
            "meeting_date": l.meeting.date,
            "base": base.key(),
            "replaced_draft_id": if body.base == "published" { body.draft_id.clone() } else { None },
            "fields": option.changes.iter().map(|d| d.field.clone()).collect::<Vec<_>>(),
            "status": status,
            "code": code,
            "operation_id": body.operation_id,
            "quotes": quotes,
        })
        .to_string()
    };
    let saved = draft_store::save_manual_stamped(
        &state,
        &access,
        &writes,
        &session,
        &headers,
        &body.listing_id,
        req,
        ManualStamp {
            mtg_date: l.meeting.date.clone(),
        },
    )
    .await;
    let (res, fresh) = match saved {
        Ok(v) => v,
        Err(e) => {
            // 結果が分からない失敗（HubSpot に書けたあと台帳の更新に失敗した、など）も記録に残す。
            // 入ったかは、同じ操作の番号で裏の再送が決め、その結果を足す（`drafts::retry_once`）。
            if e.0.is_server_error() {
                crate::audit::record_event(
                    &state.audit,
                    &session,
                    "fix_from_mtg_draft",
                    "listing",
                    &body.listing_id,
                    &meta("unknown", e.1),
                )
                .await;
            }
            return Err(e);
        }
    };
    let status = status_label(&res.status);
    // 同じ操作の 2 回目（受け付け済み）は記録を足さない
    if fresh && status != "failed" {
        crate::audit::record_event(
            &state.audit,
            &session,
            "fix_from_mtg_draft",
            "listing",
            &body.listing_id,
            &meta(status, &res.code),
        )
        .await;
    }
    Ok(result_response(res, body.listing_id))
}

fn status_label(s: &DraftOperationStatus) -> &'static str {
    match s {
        DraftOperationStatus::Saved => "saved",
        DraftOperationStatus::Pending => "pending",
        DraftOperationStatus::Failed => "failed",
    }
}

fn result_response(res: drafts::DraftOperationResponse, listing_id: String) -> Response {
    (
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(FixDraftResult {
            status: status_label(&res.status).into(),
            code: res.code,
            operation_id: res.operation_id,
            listing_id,
        }),
    )
        .into_response()
}

#[cfg(test)]
pub(super) fn export_ts(cfg: &ts_rs::Config) {
    FixDraftPreview::export_all(cfg).expect("FixDraftPreview");
    FixDraftResult::export_all(cfg).expect("FixDraftResult");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(field: &str, before: &str, from: &str, to: &str) -> HandoffChange {
        serde_json::from_value(json!({
            "field": field, "before": before, "replace_from": from, "replace_to": to,
        }))
        .unwrap()
    }
    fn row(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    /// 掲載中の文が案を作ったときから変わっていれば止める。直せない欄・無い欄も止める。
    #[test]
    fn published_text_must_match_the_proposal() {
        let published = row(&[("給与", "月給25万円"), ("公開", "公開")]);
        assert!(check_published(&published, &[change("給与", "月給25万円 ", "25", "27")]).is_ok());
        let e =
            check_published(&published, &[change("給与", "月給24万円", "24", "27")]).unwrap_err();
        assert_eq!((e.0, e.1), (StatusCode::CONFLICT, "listing_changed"));
        let e =
            check_published(&published, &[change("公開", "公開", "公開", "非公開")]).unwrap_err();
        assert_eq!(e.1, "field_unknown");
        let e = check_published(&published, &[change("無い欄", "", "", "x")]).unwrap_err();
        assert_eq!(e.1, "field_unknown");
    }

    /// OK にした直しを順に当てる。当てられない直しは返し、変わらない欄は見せない。
    #[test]
    fn plan_shows_every_change_and_keeps_what_could_not_apply() {
        let base = row(&[
            ("給与", "月給25万円"),
            ("休日", "土日祝"),
            ("仕事内容", "配送"),
        ]);
        let changes = [
            change("給与", "月給25万円", "25万円", "27万円"),
            change("給与", "月給25万円", "25万円", "26万円"),
            change("休日", "土日祝", "土日祝", "土日祝"),
        ];
        let (after, option) = plan(&base, &base, Base::Published, &changes).unwrap();
        assert_eq!(after["給与"], "月給27万円");
        assert_eq!(after["仕事内容"], "配送");
        assert_eq!(
            option.changes,
            vec![FixDraftDiff {
                field: "給与".into(),
                before: "月給25万円".into(),
                after: "月給27万円".into(),
            }]
        );
        // 2 つ目の直しは、1 つ目で直す元が変わったので当てられない
        assert_eq!(option.not_applied.len(), 1);
        assert_eq!(option.not_applied[0].replace_to, "26万円");
    }

    /// 同じ直しでも、掲載中の文から作るか、今の下書きに重ねるかで確かめの値が変わる（見た中身と違う保存を止める）。
    #[test]
    fn preview_hash_depends_on_the_base_and_the_changes() {
        let base = row(&[("給与", "月給25万円")]);
        let c = [change("給与", "月給25万円", "25万円", "27万円")];
        let (_, a) = plan(&base, &base, Base::Published, &c).unwrap();
        let (_, b) = plan(&base, &base, Base::Draft("d1"), &c).unwrap();
        let (_, again) = plan(&base, &base, Base::Published, &c).unwrap();
        assert_ne!(a.preview_hash, b.preview_hash);
        assert_eq!(a.preview_hash, again.preview_hash);
        // 今の下書きの上に重ねると、下書きの文から変わる
        let draft = row(&[("給与", "月給25万円（賞与あり）")]);
        let (after, on_draft) = plan(&draft, &base, Base::Draft("d1"), &c).unwrap();
        assert_eq!(after["給与"], "月給27万円（賞与あり）");
        assert_eq!(on_draft.changes[0].before, "月給25万円（賞与あり）");
        // 下書きで直す元が消えていれば当てられない（一部だけの下書きは作らない）
        let gone = row(&[("給与", "時給1,200円")]);
        let (_, none) = plan(&gone, &base, Base::Draft("d1"), &c).unwrap();
        assert!(none.changes.is_empty());
        assert_eq!(none.not_applied.len(), 1);
    }

    /// 下書きの理由（HubSpot に入る）は MTG の日付と欄の名前だけ。
    #[test]
    fn reason_has_only_the_date_and_fields() {
        let diffs = vec![
            FixDraftDiff {
                field: "給与".into(),
                before: "a".into(),
                after: "b".into(),
            },
            FixDraftDiff {
                field: "休日".into(),
                before: "a".into(),
                after: "b".into(),
            },
        ];
        assert_eq!(
            reason("2026-12-01", &diffs),
            "MTG（2026-12-01）で決まったことから直す: 給与・休日"
        );
    }
}
