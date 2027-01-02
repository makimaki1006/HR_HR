//! 2-9 掲載の「やること」（J20）に、初稿・転載案・掲載の動きを添える。
//!
//! 読むのは HR_HR の中にあるものだけ:
//! - 初稿: 求人の自動作成の実行（監査 Turso の `jobgen_auto_runs` + `jobgen_auto_run_deals`、ADR-040）
//! - 転載案と確認: `job_copy_transfer_drafts`（ADR-042。確認は 7 日で切れる）
//! - 媒体に入れた記録: `job_copy_transfer_posts`（ADR-042。取り消しは 1 行足して残す）
//! - 掲載の動き: 案件に結び付いた HubSpot の求人票の `kyuujin_status` と、その状態に入った時刻
//!
//! 出すのは「どこで止まっているか」と「次にだれが何をするか」だけ。
//! **作らない・公開しない・HubSpot に書かない**（初稿も転載案も媒体に入れるのも、今までの画面で人が始める）。
//!
//! ## 掲載の動きの読み方（仕様と変えた所）
//! 仕様の入力は `listing_moves`（ADR-030 の補足）。あの部品は案件管理の中だけで使える公開のされ方で、
//! かつ直近 7 日の変更の集計（`recent_changes`）をまるごと必要とするため、`src/flow` からは呼べない。
//! 同じ元（HubSpot の `kyuujin_status` と、その状態に入った時刻）を、この案件の求人だけに付いて読む。
//!
//! ## 読めなかったとき
//! 材料が無い・読めないときは空のまま「無い」「読めなかった」を分けて warnings に出す。推測で埋めない。

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, FixedOffset};
use serde_json::Value;

use super::switch::{FlowSwitchMode, Switch};
use super::*;
use crate::crm::pending;
use crate::db::turso_http::ToSqlTurso;
use crate::handlers::job_copy_live::transfer::live;
use crate::hubspot::deep_link;
use crate::hubspot::RecordType;

/// 案件に結び付いた求人 1 件。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListingRow {
    pub id: String,
    /// 求人名（読めなければ空）
    pub title: String,
    /// `kyuujin_status` の値（公開前 / 公開中 / 公開終了）。読めなければ空
    pub status: String,
    /// その状態に入った時刻（HubSpot の値のまま）
    pub entered_at: String,
    /// 公開の開始日。空なら HubSpot に登録された日（日本時間。[`listed_on`]）
    pub listed_on: Option<chrono::NaiveDate>,
    /// HRハッカーの求人票か（転載案はこの求人票からだけ作れる）
    pub hrh: bool,
    /// 保存してある求人の案（掲載前の確認が見る原稿）が、まだ HubSpot の本文に入っていない
    pub draft_not_in_body: bool,
    /// 保存してある求人の案の画像が、本文の画像と違う (画像は比べていないと知らせる)
    pub draft_images_differ: bool,
}

/// 求人の自動作成の実行 1 回。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoRun {
    pub id: String,
    /// `first`（初稿）/ `full`（完全体）
    pub stage: String,
    /// `running` / `done` / `failed`
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub error: String,
}

/// 転載案 1 つ（元の求人 x 媒体）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferDraftRow {
    pub listing_id: String,
    pub medium: String,
    /// 確認の記録（JSON）。確認していなければ空
    pub confirmation: String,
    pub created_at: String,
    pub updated_at: String,
    /// 最後に保存した人 (自動で用意しただけの案は `transfer::AUTO_BY`)
    pub updated_by: String,
}

/// 媒体に入れた記録 1 行。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferPostRow {
    pub id: String,
    pub listing_id: String,
    pub medium: String,
    /// `started`（入れ始め）/ `posted`（入れた）/ `voided`（取り消し）
    pub kind: String,
    /// `''` / `private` / `public`
    pub visibility: String,
    pub media_ref: String,
    /// 取り消した記録の id（`voided` のときだけ）
    pub voids: String,
    pub by: String,
    pub at: String,
}

/// 転載案と入れた記録（監査 Turso から読んだもの）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferRows {
    pub drafts: Vec<TransferDraftRow>,
    pub posts: Vec<TransferPostRow>,
}

/// 下書きの材料。`runs` と `transfer` は、読めなかったとき None（空と取り違えない）。
#[derive(Debug, Clone)]
pub struct Inputs {
    pub listings: Vec<ListingRow>,
    /// 求人が上限より多く、最初の分だけ読んでいる
    pub listings_truncated: bool,
    pub runs: Option<Vec<AutoRun>>,
    pub transfer: Option<TransferRows>,
    /// 元の求人ごとの、転載先の媒体で公開中の求人（D321）。読めなかったとき None
    pub live: Option<live::Found>,
    pub now: DateTime<FixedOffset>,
}

/// 求人の HubSpot オブジェクト。
const LISTING: &str = "0-420";
const LISTING_PROPERTIES: [&str; 8] = [
    LISTING_CREATED,
    LISTING_OPENED,
    "id_hrhakkaa",
    "hs_name",
    "kyuujin_status",
    "hs_v2_date_entered_current_stage",
    HRH_BODY,
    crate::job_gen::drafts::FACTS,
];
/// 求人票が HubSpot に登録された日時
pub(crate) const LISTING_CREATED: &str = "hs_createdate";
/// 媒体で公開を始めた日時 (AirWork の求人票では空のことが多い)
pub(crate) const LISTING_OPENED: &str = "koukai_kaishi_nichiji";

/// いつからの求人か: 公開の開始日、空なら HubSpot に登録された日。
/// 前から出ていた求人が後から登録されることがあるので、公開の開始日を先に見る（D321）
pub(crate) fn listed_on(opened: &str, created: &str) -> Option<chrono::NaiveDate> {
    use super::super::detect::{jst, parse_hubspot_time};
    (parse_hubspot_time(opened).or_else(|| parse_hubspot_time(created)))
        .map(|t| t.with_timezone(&jst()).date_naive())
}
/// HRハッカーの本文 (確認した原稿が入っているかを見る)
const HRH_BODY: &str = "hrh_kyuujinhyou_honbun";
/// 1 案件で読む求人の上限。超えた分は読まず、warnings に書く（黙って切らない）。
pub(crate) const MAX_LISTINGS: usize = 50;
/// 求人ごとの状態を sources に出す上限。
const MAX_LISTING_SOURCES: usize = 10;
/// 掲載中の求人の状態の値（HubSpot の `kyuujin_status`）。
pub(crate) const LIVE: &str = "公開中";

/// 掲載前の確認が OK になった求人の転載案を、自動で用意するか (A30。既定 off。`auto` で動く)。
/// 用意するのは案まで (確認・媒体に入れる・公開は人)。HubSpot にも媒体にも書かない
pub static TRANSFER_PREPARE: Switch = Switch::up_to_auto("FLOW_TRANSFER_PREPARE");

/// HubSpot に求人票が載らない媒体 (掲載中かは、ここでは見られない)
const OFF_HUBSPOT_MEDIA: &[&str] = &["aidem", "jmty"];

/// 掲載前の確認が OK になったとき (記録を入れた口から呼ぶ)、その求人の転載案を裏で用意する。すぐ返る
pub(crate) fn prepare_transfer(state: &Arc<AppState>, listing_id: &str, actor: &str) {
    if TRANSFER_PREPARE.mode() != FlowSwitchMode::Auto {
        return;
    }
    let Some(service) = crate::handlers::job_copy_live::deal_access::registered() else {
        tracing::info!("転載案の用意: 案件管理の読み取りがまだ無いので見送りました");
        return;
    };
    let (state, id, actor) = (state.clone(), listing_id.to_string(), actor.to_string());
    tokio::spawn(async move {
        let got =
            crate::handlers::job_copy_live::transfer::prepare_all(&state, &service, &id, &actor)
                .await;
        let made = got.iter().filter(|(_, r)| matches!(r, Ok(true))).count();
        let kept = got.iter().filter(|(_, r)| matches!(r, Ok(false))).count();
        let failed: Vec<String> = got
            .iter()
            .filter_map(|(m, r)| r.err().map(|c| format!("{m}:{c}")))
            .collect();
        tracing::info!(made, kept, failed = %failed.join(","), "転載案の用意: 掲載前の確認の後に作りました");
    });
}

pub static DRAFTER: ListingStatus = ListingStatus;

pub struct ListingStatus;

impl Drafter for ListingStatus {
    fn id(&self) -> &'static str {
        "listing_status"
    }
    fn label(&self) -> &'static str {
        "初稿・転載案・掲載の動き"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J20", "J20b"]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != super::super::FlowObjectType::Deal || task.object_id.is_empty() {
                return Err(DraftError(
                    "この下書きは取引の「やること」にだけ出せます".into(),
                ));
            }
            let (listings, listings_truncated) = read_listings(ctx, &task.object_id).await?;
            let ids: Vec<String> = listings.iter().map(|l| l.id.clone()).collect();
            let (runs, transfer) = match ctx.audit.as_ref() {
                Some(audit) => (
                    read_runs(audit, &task.object_id).await.ok(),
                    read_transfer(audit, &ids).await.ok(),
                ),
                None => (None, None),
            };
            let sources: Vec<String> = (listings.iter())
                .filter(|l| l.hrh && l.status != super::prepublish::NOT_TARGET_STATUS)
                .map(|l| l.id.clone())
                .collect();
            let live = live::of(ctx.hubspot()?, &sources).await.ok();
            Ok(assemble(
                task,
                &Inputs {
                    live,
                    listings,
                    listings_truncated,
                    runs,
                    transfer,
                    now: ctx.now,
                },
            ))
        })
    }
}

// ---------------------------------------------------------------------------
// 読み取り（HubSpot・監査 Turso。読むだけ）
// ---------------------------------------------------------------------------

fn prop(r: &crate::hubspot::HubSpotRecord, name: &str) -> String {
    r.properties
        .get(name)
        .cloned()
        .flatten()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 案件に結び付いた求人（最大 [`MAX_LISTINGS`] 件）と、上限で切ったかどうか。
pub(crate) async fn read_listings(
    ctx: &DraftCtx,
    deal_id: &str,
) -> Result<(Vec<ListingRow>, bool), DraftError> {
    let (rows, truncated, _) = read_listings_counted(ctx, deal_id).await?;
    Ok((rows, truncated))
}

/// [`read_listings`] と、結び付いているのに HubSpot が返さなかった求人の数。
pub(crate) async fn read_listings_counted(
    ctx: &DraftCtx,
    deal_id: &str,
) -> Result<(Vec<ListingRow>, bool, usize), DraftError> {
    let hubspot = ctx.hubspot()?;
    let (refs, more) = hubspot.list_associations("deals", deal_id, LISTING).await?;
    let mut ids: Vec<String> = refs.into_iter().map(|r| r.id).collect();
    ids.sort();
    ids.dedup();
    let truncated = more || ids.len() > MAX_LISTINGS;
    ids.truncate(MAX_LISTINGS);
    if ids.is_empty() {
        return Ok((Vec::new(), truncated, 0));
    }
    let mut rows: Vec<ListingRow> = hubspot
        .batch_read(LISTING, &ids, &LISTING_PROPERTIES)
        .await?
        .into_iter()
        .map(|r| ListingRow {
            id: r.id.clone(),
            title: prop(&r, "hs_name"),
            status: prop(&r, "kyuujin_status"),
            entered_at: prop(&r, "hs_v2_date_entered_current_stage"),
            listed_on: listed_on(&prop(&r, LISTING_OPENED), &prop(&r, LISTING_CREATED)),
            hrh: !prop(&r, "id_hrhakkaa").is_empty(),
            draft_not_in_body: super::prepublish_check::saved_draft_not_in_body(
                &prop(&r, crate::job_gen::drafts::FACTS),
                &prop(&r, HRH_BODY),
            ),
            draft_images_differ: super::prepublish_check::saved_draft_images_differ(
                &prop(&r, crate::job_gen::drafts::FACTS),
                &prop(&r, HRH_BODY),
            ),
        })
        .collect();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    let missing = ids.len().saturating_sub(rows.len());
    Ok((rows, truncated, missing))
}

fn cell(row: &HashMap<String, Value>, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// 案件に結び付いた求人票の自動作成の実行（古い順）。
async fn read_runs(audit: &AuditDb, deal_id: &str) -> Result<Vec<AutoRun>, String> {
    let deal_id = deal_id.to_string();
    pending::blocking(audit, move |db| {
        let rows = db.query(
            "SELECT r.id,r.stage,r.status,r.created_at,r.updated_at,r.error FROM jobgen_auto_runs r \
             JOIN jobgen_auto_run_deals d ON d.run_id=r.id WHERE d.deal_id=?1 ORDER BY r.created_at,r.id",
            &[&deal_id],
        )?;
        Ok(rows
            .iter()
            .map(|row| AutoRun {
                id: cell(row, "id"),
                stage: cell(row, "stage"),
                status: cell(row, "status"),
                created_at: cell(row, "created_at"),
                updated_at: cell(row, "updated_at"),
                error: cell(row, "error"),
            })
            .collect())
    })
    .await?
}

/// アイデム・ジモティーに「公開した」記録 (取り消していないもの) がある元の求人の番号。
/// 掲載 0 件の行 (J22b) に、その媒体の掲載は見ていないことを添えるため。読むのは 1 文だけ
pub(crate) async fn off_hubspot_public_listings(
    audit: &AuditDb,
) -> Result<BTreeSet<String>, String> {
    pending::blocking(audit, move |db| {
        let rows = db.query(
            "SELECT DISTINCT p.source_listing_id FROM job_copy_transfer_posts p \
             WHERE p.kind='posted' AND p.visibility='public' AND p.medium IN ('aidem','jmty') \
             AND NOT EXISTS (SELECT 1 FROM job_copy_transfer_posts v WHERE v.kind='voided' AND v.voids=p.id)",
            &[],
        )?;
        Ok(rows.iter().map(|r| cell(r, "source_listing_id")).collect())
    })
    .await?
}

/// 求人の転載案と、媒体に入れた記録。
async fn read_transfer(audit: &AuditDb, listing_ids: &[String]) -> Result<TransferRows, String> {
    if listing_ids.is_empty() {
        return Ok(TransferRows::default());
    }
    let ids = listing_ids.to_vec();
    pending::blocking(audit, move |db| {
        let marks: Vec<String> = (1..=ids.len()).map(|i| format!("?{i}")).collect();
        let params: Vec<&dyn ToSqlTurso> = ids.iter().map(|s| s as &dyn ToSqlTurso).collect();
        let drafts = db.query(
            &format!(
                "SELECT source_listing_id,medium,confirmation,created_at,updated_at,updated_by \
                 FROM job_copy_transfer_drafts WHERE source_listing_id IN ({}) \
                 ORDER BY source_listing_id,medium",
                marks.join(",")
            ),
            &params,
        )?;
        let posts = db.query(
            &format!(
                "SELECT id,source_listing_id,medium,kind,visibility,media_ref,voids,by_email,at \
                 FROM job_copy_transfer_posts WHERE source_listing_id IN ({}) ORDER BY at,id",
                marks.join(",")
            ),
            &params,
        )?;
        Ok(TransferRows {
            drafts: drafts
                .iter()
                .map(|row| TransferDraftRow {
                    listing_id: cell(row, "source_listing_id"),
                    medium: cell(row, "medium"),
                    confirmation: cell(row, "confirmation"),
                    created_at: cell(row, "created_at"),
                    updated_at: cell(row, "updated_at"),
                    updated_by: cell(row, "updated_by"),
                })
                .collect(),
            posts: posts
                .iter()
                .map(|row| TransferPostRow {
                    id: cell(row, "id"),
                    listing_id: cell(row, "source_listing_id"),
                    medium: cell(row, "medium"),
                    kind: cell(row, "kind"),
                    visibility: cell(row, "visibility"),
                    media_ref: cell(row, "media_ref"),
                    voids: cell(row, "voids"),
                    by: cell(row, "by_email"),
                    at: cell(row, "at"),
                })
                .collect(),
        })
    })
    .await?
}

// ---------------------------------------------------------------------------
// 組み立て（純粋。読むのは Inputs だけ）
// ---------------------------------------------------------------------------

/// 工程 1 つの今の状態と、次にやること。
struct Step {
    label: &'static str,
    state: String,
    next: Option<String>,
    source: &'static str,
    /// 終わっている（次に押すものが無い）
    done: bool,
}

/// 日時の文字列から日だけ取る（読めなければ元の文字列を短くして返す）。
fn day_of(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 10 && super::super::detect::parse_hubspot_time(s).is_some() {
        s[..10].to_string()
    } else if s.is_empty() {
        String::new()
    } else {
        short(s)
    }
}

fn short(s: &str) -> String {
    let t = s.trim();
    if t.chars().count() <= 80 {
        t.to_string()
    } else {
        format!("{}…", t.chars().take(80).collect::<String>())
    }
}

fn stage_label(stage: &str) -> &str {
    match stage {
        "first" => "初稿",
        "full" => "完全体",
        other => other,
    }
}

fn first_step(input: &Inputs, warnings: &mut Vec<String>) -> Step {
    const SOURCE: &str = "監査 DB の jobgen_auto_runs（求人票の自動作成）";
    let Some(runs) = input.runs.as_ref() else {
        warnings.push("初稿（求人票の自動作成）の記録を読めませんでした".into());
        return Step {
            label: "初稿",
            state: "読めませんでした".into(),
            next: Some("案件管理で初稿の状態を確かめてください".into()),
            source: SOURCE,
            done: false,
        };
    };
    let latest = runs.last();
    let done = runs.iter().rev().find(|r| r.status == "done");
    let failed = runs.iter().rev().find(|r| r.status == "failed");
    if latest.is_some_and(|r| r.status == "running") {
        Step {
            label: "初稿",
            state: "作成中".into(),
            next: Some("終わるのを待ちます（止まっていれば案件管理で作り直します）".into()),
            source: SOURCE,
            done: false,
        }
    } else if let Some(d) = done {
        Step {
            label: "初稿",
            state: format!(
                "あり（{}・{} 作成）",
                stage_label(&d.stage),
                day_of(&d.created_at)
            ),
            next: None,
            source: SOURCE,
            done: true,
        }
    } else if let Some(f) = failed {
        Step {
            label: "初稿",
            state: format!("失敗（{}）", short(&f.error)),
            next: Some("CS が案件管理で作り直します".into()),
            source: SOURCE,
            done: false,
        }
    } else if input.listings.iter().any(|l| l.status == LIVE) {
        // 自動作成を使わずに登録した求人がもう公開中なら、初稿から作り直すことはない
        Step {
            label: "初稿",
            state: "公開中の求人があります（自動作成の記録はありません）".into(),
            next: None,
            source: SOURCE,
            done: true,
        }
    } else {
        Step {
            label: "初稿",
            state: "まだありません".into(),
            next: Some("CS が案件管理で初稿（求人票の自動作成）を始めます".into()),
            source: SOURCE,
            done: false,
        }
    }
}

/// 確認の記録（`{"by":..,"at":..,"content_hash":..}`）を読んだもの。
struct Confirmation {
    at: String,
    expired: bool,
}

fn confirmations(input: &Inputs, warnings: &mut Vec<String>) -> Option<Vec<Confirmation>> {
    let rows = &input.transfer.as_ref()?.drafts;
    let now = input.now.with_timezone(&chrono::Utc);
    let mut unreadable = 0;
    let mut out = Vec::new();
    for row in rows {
        if row.confirmation.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<crate::job_gen::transfer::Confirmation>(&row.confirmation) {
            Ok(c) => out.push(Confirmation {
                expired: crate::job_gen::transfer::confirmation_expired(&c.at, now),
                at: c.at,
            }),
            Err(_) => unreadable += 1,
        }
    }
    if unreadable > 0 {
        warnings.push(format!(
            "確認の記録が読めない転載案が {unreadable} 件あります（未確認として扱います）"
        ));
    }
    Some(out)
}

/// 取り消していない「入れ始め」「入れた」の記録
fn live_posts(t: &TransferRows) -> Vec<&TransferPostRow> {
    let voided: BTreeSet<&str> = (t.posts.iter())
        .filter(|p| p.kind == "voided")
        .map(|p| p.voids.as_str())
        .collect();
    (t.posts.iter())
        .filter(|p| matches!(p.kind.as_str(), "started" | "posted"))
        .filter(|p| !voided.contains(p.id.as_str()))
        .collect()
}

/// 自動で用意しただけの案 (人が保存も確認もしておらず、媒体に入れた記録も無い)
fn auto_only(t: &TransferRows, d: &TransferDraftRow) -> bool {
    d.updated_by == crate::handlers::job_copy_live::transfer::AUTO_BY
        && d.confirmation.trim().is_empty()
        && !live_posts(t)
            .iter()
            .any(|p| p.listing_id == d.listing_id && p.medium == d.medium)
}

/// 確認の段で数える案 (人が使うと選んだ案)。自動で用意しただけの案は数えない
fn used_drafts(t: &TransferRows) -> Vec<&TransferDraftRow> {
    t.drafts.iter().filter(|d| !auto_only(t, d)).collect()
}

/// 直した案がまだ本文に入っていない求人があるときの文
const DRAFT_NOT_IN_BODY: &str = "直した案がまだ求人票の本文に入っていません";

fn second_step(input: &Inputs, warnings: &mut Vec<String>) -> Step {
    const SOURCE: &str = "監査 DB の job_copy_transfer_drafts（転載案）";
    let Some(transfer) = input.transfer.as_ref() else {
        warnings.push("転載案の記録を読めませんでした".into());
        return Step {
            label: "転載案",
            state: "読めませんでした".into(),
            next: Some("案件管理で転載案の状態を確かめてください".into()),
            source: SOURCE,
            done: false,
        };
    };
    if input.listings.is_empty() {
        return Step {
            label: "転載案",
            state: "求人がまだありません".into(),
            next: Some("先に初稿を作ります".into()),
            source: SOURCE,
            done: false,
        };
    }
    let not_in_body = input
        .listings
        .iter()
        .filter(|l| l.draft_not_in_body)
        .count();
    if not_in_body > 0 {
        warnings.push(format!(
            "{DRAFT_NOT_IN_BODY}（{not_in_body} 件）。転載案は今の本文から作るので、媒体と HubSpot の中身がずれます"
        ));
    }
    let images = input
        .listings
        .iter()
        .filter(|l| l.draft_images_differ)
        .count();
    if images > 0 {
        warnings.push(format!(
            "保存した求人の案の画像が、本文の画像と違う求人が {images} 件あります。画像は比べていません（媒体に入れるときに確かめてください）"
        ));
    }
    if transfer.drafts.is_empty() {
        if not_in_body > 0 {
            return Step {
                label: "転載案",
                state: format!("まだありません（{DRAFT_NOT_IN_BODY}）"),
                next: Some("直した案を HubSpot の求人票の本文に入れてから、掲載前の確認をし直します。入るまで、転載案は作りません（古い本文から作らないため）".into()),
                source: SOURCE,
                done: false,
            };
        }
        if input.listings.iter().any(|l| l.status == LIVE) && !input.listings.iter().any(|l| l.hrh)
        {
            return Step {
                label: "転載案",
                state: "作れません（HRハッカーの求人票がありません）".into(),
                next: Some("転載案は HRハッカーの求人票からだけ作れます。ほかの媒体に載せるなら、媒体の画面で作ります".into()),
                source: SOURCE,
                done: true,
            };
        }
        return Step {
            label: "転載案",
            state: "まだありません".into(),
            next: Some(if TRANSFER_PREPARE.mode() == FlowSwitchMode::Auto {
                "掲載前の確認で「確認をした日」を入れると、転載案を自動で用意します（仮の決め）。用意されなければ、CS が案件管理で作ります".into()
            } else {
                "CS が案件管理で転載案を作ります".into()
            }),
            source: SOURCE,
            done: false,
        };
    }
    let media: BTreeSet<&str> = transfer.drafts.iter().map(|d| d.medium.as_str()).collect();
    let auto = transfer.drafts.len() - used_drafts(transfer).len();
    let note = if auto > 0 {
        format!("、うち自動で用意しただけの案 {auto} 案")
    } else {
        String::new()
    };
    Step {
        label: "転載案",
        state: format!(
            "あり（{} 案・{} 媒体{note}）",
            transfer.drafts.len(),
            media.len()
        ),
        next: None,
        source: SOURCE,
        done: true,
    }
}

fn third_step(input: &Inputs, warnings: &mut Vec<String>) -> Step {
    const SOURCE: &str = "監査 DB の job_copy_transfer_drafts の確認の記録";
    let Some(transfer) = input.transfer.as_ref() else {
        return Step {
            label: "確認",
            state: "読めませんでした".into(),
            next: Some("案件管理で転載案の状態を確かめてください".into()),
            source: SOURCE,
            done: false,
        };
    };
    let used = used_drafts(transfer);
    if used.is_empty() && !transfer.drafts.is_empty() {
        return Step {
            label: "確認",
            state: format!(
                "自動で用意した案が {} 案（まだ使う媒体を選んでいません）",
                transfer.drafts.len()
            ),
            next: Some("使う媒体の転載案を開いて確かめ、「確認した」を押します。使わない媒体の案は、そのままでかまいません".into()),
            source: SOURCE,
            done: false,
        };
    }
    if transfer.drafts.is_empty() {
        return Step {
            label: "確認",
            state: "確認する案がありません".into(),
            next: None,
            source: SOURCE,
            done: true,
        };
    }
    let Some(confirmed) = confirmations(input, warnings) else {
        return Step {
            label: "確認",
            state: "読めませんでした".into(),
            next: Some("案件管理で転載案の状態を確かめてください".into()),
            source: SOURCE,
            done: false,
        };
    };
    let expired = confirmed.iter().filter(|c| c.expired).count();
    // 確認の記録が無い・読めない案（1 案でも残れば済みにしない。D56 と同じ考え方）
    // 自動で用意しただけの案は数えない (使わない媒体の分で止めない)
    let unconfirmed = used.len().saturating_sub(confirmed.len());
    if confirmed.is_empty() {
        Step {
            label: "確認",
            state: "未確認".into(),
            next: Some("CS が転載案を確認して「確認した」を押します".into()),
            source: SOURCE,
            done: false,
        }
    } else if expired > 0 {
        Step {
            label: "確認",
            state: if unconfirmed > 0 {
                format!("確認が古い（{expired} 案・7 日超）・未確認 {unconfirmed} 案")
            } else {
                format!("確認が古い（{expired} 案・7 日超）")
            },
            next: Some("CS が確認し直します".into()),
            source: SOURCE,
            done: false,
        }
    } else if unconfirmed > 0 {
        Step {
            label: "確認",
            state: format!(
                "一部だけ確認済み（確認済み {} 案・未確認 {unconfirmed} 案）",
                confirmed.len()
            ),
            next: Some("CS が残りの転載案を確認して「確認した」を押します".into()),
            source: SOURCE,
            done: false,
        }
    } else {
        let newest = confirmed.iter().map(|c| c.at.as_str()).max().unwrap_or("");
        Step {
            label: "確認",
            state: format!("確認済み（{}）", day_of(newest)),
            next: None,
            source: SOURCE,
            done: true,
        }
    }
}

fn fourth_step(input: &Inputs, warnings: &mut Vec<String>) -> Step {
    const SOURCE: &str = "監査 DB の job_copy_transfer_posts（媒体に入れた記録）";
    let Some(transfer) = input.transfer.as_ref() else {
        warnings.push("媒体に入れた記録を読めませんでした".into());
        return Step {
            label: "媒体に入れる",
            state: "読めませんでした".into(),
            next: Some("案件管理で入れた記録を確かめてください".into()),
            source: SOURCE,
            done: false,
        };
    };
    // 取り消しは、元の記録の id を指す 1 行で残る（消さない）
    let live = live_posts(transfer);
    let posted = live.iter().filter(|p| p.kind == "posted").count();
    let started = live.len() - posted;
    let public = live
        .iter()
        .filter(|p| p.kind == "posted" && p.visibility == "public")
        .count();
    let private = posted - public;
    if public > 0 {
        let note = if private > 0 {
            format!("（ほかに非公開 {private} 件）")
        } else {
            String::new()
        };
        Step {
            label: "媒体に入れる",
            state: format!("公開した記録が {public} 件{note}"),
            next: None,
            source: SOURCE,
            done: true,
        }
    } else if posted > 0 {
        // 非公開で入れただけでは、掲載まで済んだことにしない
        Step {
            label: "媒体に入れる",
            state: format!("非公開で入れた記録だけが {private} 件"),
            // 元の求人が掲載中でも、転載先で公開した証拠にはならない (記録から転載先の求人は決まらない)
            next: Some(format!("非公開の記録が {private} 件残っています。媒体で公開したか確かめ、公開した記録（「公開されている」）を入れます")),
            source: SOURCE,
            done: false,
        }
    } else if started > 0 {
        Step {
            label: "媒体に入れる",
            state: format!("入れ始めの記録が {started} 件"),
            next: Some("入れ終わったら「入れた」を押します".into()),
            source: SOURCE,
            done: false,
        }
    } else {
        Step {
            label: "媒体に入れる",
            state: "記録がありません".into(),
            next: Some(if input.listings.iter().any(|l| l.status == LIVE) {
                "CS が媒体に入れます（公開は人が押します）。ほかの媒体に載せないなら、取引のステージを「求人出稿完了」に移します".into()
            } else {
                "CS が媒体に入れます（公開は人が押します）".into()
            }),
            source: SOURCE,
            done: false,
        }
    }
}

/// HubSpot に載らない媒体 (アイデム・ジモティー) に「公開した」記録 (取り消していないもの) の数。非公開の記録は数えない
fn off_hubspot_posted(input: &Inputs) -> usize {
    let Some(t) = input.transfer.as_ref() else {
        return 0;
    };
    live_posts(t)
        .iter()
        .filter(|p| p.kind == "posted" && p.visibility == "public")
        .filter(|p| OFF_HUBSPOT_MEDIA.contains(&p.medium.as_str()))
        .count()
}

/// 掲載まで済んだ後にすること (取引のステージは人が HubSpot で移す)
const AFTER_LIVE: &str = "取引のステージを「求人出稿完了」に移します（人が HubSpot で）。この後は、掲載中になった知らせ・掲載 0 件・7 日応募なしの見張りが続きます";
/// アイデム・ジモティーだけに載せたとき (求人票が HubSpot に載らず、見張りの 3 つはどれも出ない)
const AFTER_OFF_HUBSPOT: &str = "取引のステージを「求人出稿完了」に移します（人が HubSpot で）。アイデム・ジモティーは自動の見張りがありません。媒体の画面で掲載を確かめ、掲載が始まったことをお客様に知らせます";

fn fifth_step(input: &Inputs, warnings: &mut Vec<String>) -> Step {
    const SOURCE: &str = "HubSpot の求人票の kyuujin_status";
    if input.listings.is_empty() {
        return Step {
            label: "掲載中の求人",
            state: "求人がありません".into(),
            next: Some("初稿から作ります".into()),
            source: SOURCE,
            done: false,
        };
    }
    let unknown = input
        .listings
        .iter()
        .filter(|l| l.status.is_empty())
        .count();
    if unknown > 0 {
        warnings.push(format!("状態が読めない求人が {unknown} 件あります"));
    }
    let live = input.listings.iter().filter(|l| l.status == LIVE).count();
    let off = off_hubspot_posted(input);
    if live == 0 && off > 0 {
        // アイデム・ジモティーは HubSpot に求人票が載らない。入れた記録 (掲載日と URL) で次へ進める
        warnings.push(format!(
            "HubSpot の求人票で掲載中は 0 件です。アイデム・ジモティーに公開した記録が {off} 件あり、この媒体の掲載中かはここでは見られません（仮の決め: 公開した記録で次へ進めます）"
        ));
        return Step {
            label: "掲載中の求人",
            state: format!("HubSpot では 0 件・アイデム／ジモティーに公開した記録 {off} 件"),
            next: Some(AFTER_OFF_HUBSPOT.into()),
            source: SOURCE,
            done: true,
        };
    }
    if live == 0 {
        warnings.push("掲載中の求人が 0 件です（掲載が 0 件）".into());
        Step {
            label: "掲載中の求人",
            state: format!("0 件（求人 {} 件）", input.listings.len()),
            next: Some("求人票の状態と、媒体に入れた記録を確かめてください".into()),
            source: SOURCE,
            done: false,
        }
    } else {
        Step {
            label: "掲載中の求人",
            state: format!("{live} 件（求人 {} 件）", input.listings.len()),
            next: Some(if off > 0 {
                format!("{AFTER_LIVE}。アイデム・ジモティーに公開した分は自動の見張りがないので、媒体の画面で確かめます")
            } else {
                AFTER_LIVE.into()
            }),
            source: SOURCE,
            done: true,
        }
    }
}

/// 転載先の媒体でもう公開中の求人を見る（D321）。
/// - 同じ求人がある媒体: 「もう公開中です」の欄を返し、その媒体の案を数えから外す（載せるよう促さない）
/// - 決めきれない・読めなかった: 先頭の注意に書く
///
/// HR_HR から入れた記録のある媒体は、公開中なのが当たり前なので、そのまま数える
fn already_live(input: &Inputs, warnings: &mut Vec<String>) -> (Vec<FlowDraftField>, Inputs) {
    let mut kept = input.clone();
    let Some(live) = &input.live else {
        warnings.push("AirWork・リクロジで公開中の求人を読めませんでした。二重に載せないよう、この 2 つの媒体の転載案は作りません。少し待ってから作り直してください".into());
        return (vec![], kept);
    };
    if !live.company_unread.is_empty() {
        warnings.push("同じ会社のほかの取引の求人を見られませんでした（会社が付いていないか、読めませんでした）。そこで公開中の AirWork・リクロジの求人は、媒体の画面で確かめてください".into());
    }
    let media: HashMap<_, _> = crate::job_gen::transfer::media().into_iter().collect();
    let posted = |listing: &str, medium: &str| {
        (input.transfer.iter().flat_map(live_posts))
            .any(|p| p.listing_id == listing && p.medium == medium)
    };
    let mut fields = Vec::new();
    for l in &input.listings {
        for m in live.media.get(&l.id).into_iter().flatten() {
            if posted(&l.id, &m.medium) {
                continue;
            }
            let name = media.get(m.medium.as_str()).copied().unwrap_or(&m.medium);
            let jobs: Vec<String> = (m.jobs.iter())
                .map(|j| {
                    let other = match (j.other_deal, j.matched) {
                        (true, true) => "・別の取引の求人。求人名と勤務地が同じ",
                        (true, false) => "・別の取引の求人",
                        _ => "",
                    };
                    format!("{}（{}・求人 {}{other}）", j.title, j.place, j.listing_id)
                })
                .collect();
            let mut jobs = jobs.join("、");
            if m.more > 0 {
                jobs.push_str(&format!("、ほか {} 件", m.more));
            }
            if !m.same {
                warnings.push(format!(
                    "{name}に公開中の求人があります。「{}」と同じ求人でないか確かめてください: {jobs}",
                    listing_label(l)
                ));
                continue;
            }
            fields.push(FlowDraftField {
                label: format!("{name}（{}）", listing_label(l)),
                current: Some(format!("もう公開中です: {jobs}")),
                proposed: Some("この媒体の転載案は作りません（載せなくてよい）".into()),
                source: "HubSpot の求人票の kyuujin_status".into(),
            });
            if let Some(t) = &mut kept.transfer {
                (t.drafts).retain(|d| d.listing_id != l.id || d.medium != m.medium);
            }
        }
    }
    (fields, kept)
}

fn listing_url(portal: &str, id: &str) -> String {
    format!("https://app.hubspot.com/contacts/{portal}/record/{LISTING}/{id}/")
}

/// 下書きを組み立てる。
pub fn assemble(task: &FlowTask, input: &Inputs) -> Vec<FlowDraft> {
    let portal = deep_link::hubspot_portal_id();
    let mut warnings: Vec<String> = Vec::new();
    let (already, kept) = already_live(input, &mut warnings);
    let input = &kept;
    if input.listings_truncated {
        warnings.push(format!(
            "求人が {MAX_LISTINGS} 件を超えています。最初の {MAX_LISTINGS} 件だけ見ています"
        ));
    }
    let steps = [
        first_step(input, &mut warnings),
        second_step(input, &mut warnings),
        third_step(input, &mut warnings),
        fourth_step(input, &mut warnings),
        fifth_step(input, &mut warnings),
    ];
    let fields: Vec<FlowDraftField> = (steps.iter())
        .map(|s| FlowDraftField {
            label: s.label.to_string(),
            current: Some(s.state.clone()),
            proposed: s.next.clone(),
            source: s.source.to_string(),
        })
        .chain(already)
        .collect();
    // 止まっている所 = 終わっていない一番前の工程
    let stopped = steps.iter().find(|s| !s.done).map(|s| s.label);
    let title = match stopped {
        Some(label) => format!("初稿・転載案・掲載の動き（止まっている所: {label}）"),
        None => "初稿・転載案・掲載の動き（すべて進んでいます）".to_string(),
    };

    let mut sources = vec![
        FlowDraftSource {
            label: "案件管理（初稿・転載案・確認・入れた記録）".into(),
            url: Some(format!("/app/job-copy?deal={}", task.object_id)),
            quote: None,
            at: None,
            audience: FlowAudience::Owner,
            deal_owner_only: false,
        },
        FlowDraftSource {
            label: "取引（HubSpot）".into(),
            url: Some(deep_link::record_url(
                &portal,
                RecordType::Deal,
                &task.object_id,
            )),
            quote: None,
            at: None,
            audience: FlowAudience::Owner,
            deal_owner_only: false,
        },
    ];
    // 転載案の画面は、案のある求人を 1 つだけ示す（求人ごとに開く）
    if let Some(d) = input
        .transfer
        .as_ref()
        .and_then(|t| t.drafts.first())
        .and_then(|d| input.listings.iter().find(|l| l.id == d.listing_id))
    {
        sources.push(FlowDraftSource {
            label: format!("転載案の画面（{}）", listing_label(d)),
            url: Some(format!(
                "/app/job-copy?deal={}&listing={}",
                task.object_id, d.id
            )),
            quote: None,
            at: None,
            audience: FlowAudience::Owner,
            deal_owner_only: false,
        });
    }
    for l in input.listings.iter().take(MAX_LISTING_SOURCES) {
        let status = if l.status.is_empty() {
            "状態不明"
        } else {
            l.status.as_str()
        };
        let entered = day_of(&l.entered_at);
        sources.push(FlowDraftSource {
            label: if entered.is_empty() {
                format!("{}（{status}）", listing_label(l))
            } else {
                format!("{}（{status}・{entered} から）", listing_label(l))
            },
            url: Some(listing_url(&portal, &l.id)),
            quote: None,
            at: None,
            audience: FlowAudience::Owner,
            deal_owner_only: false,
        });
    }
    if input.listings.len() > MAX_LISTING_SOURCES {
        warnings.push(format!(
            "求人が {} 件あります。求人ごとの状態は最初の {MAX_LISTING_SOURCES} 件だけ出しています",
            input.listings.len()
        ));
    }

    vec![FlowDraft {
        id: "status".into(),
        kind: FlowDraftKind::Checklist,
        title,
        fields,
        warnings,
        sources,
        ..Default::default()
    }]
}

pub(crate) fn listing_label(l: &ListingRow) -> String {
    if l.title.is_empty() {
        format!("求人 {}", l.id)
    } else {
        l.title.clone()
    }
}

#[cfg(test)]
#[path = "listing_status_tests.rs"]
pub(crate) mod tests;
