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
/// 先に当てた同じ欄の直しで直す元が変わり、当てられなかった直し。1 つでもあれば入れられない。
#[derive(Debug, Clone, Serialize, PartialEq, TS)]
pub struct FixDraftNotApplied {
    pub field: String,
    pub replace_from: String,
    pub replace_to: String,
}
/// 入れ方 1 つ（掲載中の文から作る／今の下書きの上に重ねる）で、どう変わるか。
#[derive(Debug, Clone, Serialize, TS)]
pub struct FixDraftOption {
    pub changes: Vec<FixDraftDiff>,
    pub not_applied: Vec<FixDraftNotApplied>,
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
    /// saved = 入った / pending = HubSpot への反映待ち（まだ入っていない） / failed = 入らなかった。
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
pub(super) fn plan(
    base_row: &BTreeMap<String, String>,
    base: Base<'_>,
    changes: &[HandoffChange],
) -> Result<(BTreeMap<String, String>, FixDraftOption), ReadError> {
    let mut list: Vec<(String, String, String)> = Vec::new();
    let mut not_applied = Vec::new();
    for c in changes {
        let Some(now) = base_row
            .get(&c.field)
            .filter(|_| core::editable_hrh_column(&c.field))
        else {
            return Err(ReadError(StatusCode::BAD_REQUEST, "field_unknown"));
        };
        let i = match list.iter().position(|(f, ..)| *f == c.field) {
            Some(i) => i,
            None => {
                let now = now.trim().to_string();
                list.push((c.field.clone(), now.clone(), now));
                list.len() - 1
            }
        };
        match core::apply(&list[i].2, &c.replace_from, &c.replace_to) {
            Some(after) => list[i].2 = after,
            None => not_applied.push(FixDraftNotApplied {
                field: c.field.clone(),
                replace_from: c.replace_from.clone(),
                replace_to: c.replace_to.clone(),
            }),
        }
    }
    let mut row = base_row.clone();
    let mut diffs = Vec::new();
    for (field, before, after) in list {
        if before != after {
            row.insert(field.clone(), after.clone());
            diffs.push(FixDraftDiff {
                field,
                before,
                after,
            });
        }
    }
    let preview_hash = drafts::hash(
        &json!({"base": base.key(), "changes": &diffs, "not_applied": &not_applied}).to_string(),
    );
    Ok((
        row,
        FixDraftOption {
            changes: diffs,
            not_applied,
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

fn current_draft(properties: &BTreeMap<String, Option<String>>) -> Option<DraftSnapshot> {
    properties
        .get(drafts::FACTS)
        .and_then(|v| v.as_deref())
        .filter(|v| !v.trim().is_empty())
        .and_then(|raw| serde_json::from_str::<DraftSnapshot>(raw).ok())
        .filter(DraftSnapshot::valid)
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
    let (_, published) = plan(&l.published, Base::Published, &body.changes)?;
    let current = match current_draft(&l.properties) {
        Some(d) => {
            let (_, on_draft) = plan(&d.row, Base::Draft(&d.draft_id), &body.changes)?;
            let edit = d.manual_edit.as_ref();
            Some(FixDraftCurrent {
                draft_id: d.draft_id.clone(),
                created_at: d.created_at.clone(),
                author: edit.and_then(|e| e.author.clone()),
                mtg_date: edit.and_then(|e| e.mtg_date.clone()),
                manual: edit.is_some(),
                review_status: review_label(&d),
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
    let current = current_draft(&l.properties);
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
            &l.published,
            drafts::hash(&l.published_body),
            None,
        ),
        ("draft", Some(d)) => (
            Base::Draft(&d.draft_id),
            &d.row,
            drafts::hash(&drafts::compose_body(&d.row)),
            Some(d.draft_id.clone()),
        ),
        ("draft", None) => return Err(ReadError(StatusCode::CONFLICT, "draft_changed")),
        _ => return Err(ReadError(StatusCode::BAD_REQUEST, "base_invalid")),
    };
    let (row, option) = plan(base_row, base, &body.changes)?;
    if !option.not_applied.is_empty() || option.changes.is_empty() {
        return Err(ReadError(StatusCode::CONFLICT, "change_not_applicable"));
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
    let res = draft_store::save_manual_stamped(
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
    .await?;
    let status = match res.status {
        DraftOperationStatus::Saved => "saved",
        DraftOperationStatus::Pending => "pending",
        DraftOperationStatus::Failed => "failed",
    };
    if status != "failed" {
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
        let meta = json!({
            "by": l.email,
            "deal_id": body.deal_id,
            "meeting_uuid": l.meeting.uuid,
            "meeting_date": l.meeting.date,
            "base": base.key(),
            "replaced_draft_id": if body.base == "published" { body.draft_id.clone() } else { None },
            "fields": option.changes.iter().map(|d| d.field.clone()).collect::<Vec<_>>(),
            "status": status,
            "operation_id": res.operation_id,
            "quotes": quotes,
        });
        crate::audit::record_event(
            &state.audit,
            &session,
            "fix_from_mtg_draft",
            "listing",
            &body.listing_id,
            &meta.to_string(),
        )
        .await;
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(FixDraftResult {
            status: status.into(),
            code: res.code,
            operation_id: res.operation_id,
            listing_id: body.listing_id,
        }),
    )
        .into_response())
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
        let (after, option) = plan(&base, Base::Published, &changes).unwrap();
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
        let (_, a) = plan(&base, Base::Published, &c).unwrap();
        let (_, b) = plan(&base, Base::Draft("d1"), &c).unwrap();
        let (_, again) = plan(&base, Base::Published, &c).unwrap();
        assert_ne!(a.preview_hash, b.preview_hash);
        assert_eq!(a.preview_hash, again.preview_hash);
        // 今の下書きの上に重ねると、下書きの文から変わる
        let draft = row(&[("給与", "月給25万円（賞与あり）")]);
        let (after, on_draft) = plan(&draft, Base::Draft("d1"), &c).unwrap();
        assert_eq!(after["給与"], "月給27万円（賞与あり）");
        assert_eq!(on_draft.changes[0].before, "月給25万円（賞与あり）");
        // 下書きで直す元が消えていれば当てられない（一部だけの下書きは作らない）
        let gone = row(&[("給与", "時給1,200円")]);
        let (_, none) = plan(&gone, Base::Draft("d1"), &c).unwrap();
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
