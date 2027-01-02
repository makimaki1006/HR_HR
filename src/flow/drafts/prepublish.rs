//! 3-5 掲載前の確認の日の記録（取引 + 求人ごと）。
//!
//! CS が原稿を最後に確かめた日を、HubSpot に項目を作らず HR_HR 側の記録（`flow_records` の
//! `prepublish_ok`、D02）に残す。表と口（`PUT /api/flow/records/{取引}/{種類}`）は 2-0（`records.rs`）にある。
//! ここは今の状態を出す下書き。
//!
//! ## 記録の形（2-0 の `records.rs` と同じ）
//! - 値は確認した日（`YYYY-MM-DD`）1 つ。押した人と時刻は、記録の `by` / `at`（保存の口が入れる）
//! - 取り消しは空の値で保存する。空の記録は読まれないので「記録なし」に戻る。前後の値は 2-0 が `activity_logs` に残す
//! - 確認した日は J20 を「入稿」の「やること」に分けるときの日の元（2-0 の周回が `record:prepublish_ok` で読む）
//!
//! ## やらないこと
//! HubSpot に項目を作らない。公開しない。確認済みでも自動では入稿しない（媒体に入れるのは人）。

use chrono::NaiveDate;

use super::super::records::{PREPUBLISH_FIX, PREPUBLISH_OK};
use super::listing_status::{read_listings_counted, ListingRow, LIVE, MAX_LISTINGS};
use super::*;
use crate::hubspot::deep_link;
use crate::hubspot::RecordType;

/// 求人ごとの状態を sources に出す上限。
const MAX_LISTING_SOURCES: usize = 10;
/// 掲載前の確認の対象から外す求人の状態（`kyuujin_status`）。公開を終えた求人は確かめる原稿が無いので数えない
/// （D64。2-0 の周回の `complete_listing_records` と同じ）。
pub const NOT_TARGET_STATUS: &str = "公開終了";

/// 契約の始まりが分からないとき、もう公開中の求人は、この日数の間に始まった分だけを対象にする（仮。D318）
const DAYS_WITHOUT_START: i64 = 30;

/// 契約の始まりの何日前からの求人を、この契約のものとみなすか（仮。D322）
const DAYS_BEFORE_START: i64 = 14;

/// もう公開中の求人を対象にする、始まりの日（公開の開始日。空なら登録日）の下限: 契約の始まりの 14 日前（D322）。
/// 分からない・まだ始まっていなければ直近 30 日（D318）。前の契約と重なるときは [`after_previous`] で詰める
pub fn check_from(contract_start: Option<NaiveDate>, today: NaiveDate) -> NaiveDate {
    contract_start
        .filter(|d| *d <= today)
        .map_or(today - chrono::Duration::days(DAYS_WITHOUT_START), |d| {
            d - chrono::Duration::days(DAYS_BEFORE_START)
        })
}

/// 前の契約の終わりが `from` から後なら、その翌日からにする（前の契約の求人を混ぜない。D322）。
/// 契約の始まりから後の求人は、いつも対象。始まりの 14 日後より先まで続く契約は、並んで動く別の契約（別の拠点など）とみなして見ない（仮）
pub fn after_previous(
    from: NaiveDate,
    start: NaiveDate,
    ends: impl Iterator<Item = NaiveDate>,
) -> NaiveDate {
    let last = start + chrono::Duration::days(DAYS_BEFORE_START);
    (ends.filter(|d| *d >= from && *d <= last))
        .filter_map(|d| d.succ_opt())
        .max()
        .map_or(from, |d| d.min(start).max(from))
}

/// 掲載前の確認の対象か。周回（行を出すか・そろったか）と下書きが、この 1 つの決まりを使う。
/// - 公開終了でも公開中でもない求人（これから公開する）
/// - 公開中の求人のうち、`from`（[`check_from`]）以後に始まったもの。
///   HubSpot には初めから公開中で入る求人が多く、公開前だけを見ると確かめる求人が無いため（D318）
pub fn is_target(status: &str, listed_on: Option<NaiveDate>, from: NaiveDate) -> bool {
    match status {
        NOT_TARGET_STATUS => false,
        LIVE => listed_on.is_some_and(|d| d >= from),
        _ => true,
    }
}

/// 対象の決まりを当てた、取引の求人。
pub(super) struct Checked {
    pub listings: Vec<(ListingRow, bool)>,
    pub truncated: bool,
    pub missing: usize,
    /// 公開中の求人があるのに、契約の始まりか、前の契約の終わりが分からないときの注意
    pub note: Option<String>,
}

/// 取引の求人を読み、1 件ずつ掲載前の確認の対象かを付ける（下書き 2 つで使う）。
pub(super) async fn read_checked(ctx: &DraftCtx, deal_id: &str) -> Result<Checked, DraftError> {
    let (rows, truncated, missing) = read_listings_counted(ctx, deal_id).await?;
    let live = rows.iter().any(|l| l.status == LIVE);
    let mut note = None;
    let mut start = None;
    if live {
        const START: &str = crate::flow::rules::CONTRACT_START;
        let deal = ctx.hubspot()?.get_object("deals", deal_id, &[START]).await;
        let deal = deal.map(|d| d.properties.get(START).cloned().flatten());
        start = (deal.as_ref().ok())
            .and_then(|v| crate::flow::detect::parse_hubspot_time(v.as_deref()?))
            .map(|t| t.with_timezone(&crate::flow::detect::jst()).date_naive());
        let why = match (&deal, start) {
            (Err(_), _) => Some("契約の始まりを読めなかった"),
            (_, None) => Some("契約の始まりが入っていない"),
            _ => None,
        };
        note = why.map(|w| {
            format!("{w}ので、公開中の求人は直近 {DAYS_WITHOUT_START} 日に始まった分だけを見ています（仮の決め）。")
        });
    }
    let today = ctx.now.date_naive();
    let days = (rows.iter().filter(|l| l.status == LIVE))
        .filter_map(|l| l.listed_on)
        .collect();
    let deal = [(deal_id.to_string(), start, days)];
    let (from, sure) =
        match crate::flow::read::check_froms(ctx.hubspot()?, &deal, today, &mut Default::default())
            .await
        {
            Ok(found) => found[deal_id],
            Err(_) => (check_from(start, today), false),
        };
    if !sure {
        note = Some(format!(
            "{}前の契約の終わりを確かめられないので、前の契約で公開した求人が混ざっていることがあります。",
            note.unwrap_or_default()
        ));
    }
    Ok(Checked {
        listings: rows
            .into_iter()
            .map(|l| {
                let target = is_target(&l.status, l.listed_on, from);
                (l, target)
            })
            .collect(),
        truncated,
        missing,
        note,
    })
}

/// 記録の値（確認した日）。`YYYY-MM-DD` でなければ None。
pub fn confirmed_day(record: &FlowRecordValue) -> Option<NaiveDate> {
    let v = record.value.trim();
    (v.len() == 10)
        .then(|| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok())
        .flatten()
}

pub static DRAFTER: Prepublish = Prepublish;

pub struct Prepublish;

impl Drafter for Prepublish {
    fn id(&self) -> &'static str {
        "prepublish"
    }
    fn label(&self) -> &'static str {
        "掲載前の確認の記録"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J20b"]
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
            let read = read_checked(ctx, &task.object_id).await?;
            let missing = read.missing;
            let rows: Vec<Row> = (read.listings.into_iter())
                .map(|(listing, target)| {
                    let of = |kind: &str| {
                        (ctx.records.iter()).find(|r| r.kind == kind && r.sub_id == listing.id)
                    };
                    Row {
                        record: of(PREPUBLISH_OK).cloned(),
                        fix: of(PREPUBLISH_FIX).cloned(),
                        target,
                        listing,
                    }
                })
                .collect();
            let mut out = assemble(task, &rows, read.truncated, ctx.unread);
            out[0].warnings.extend(read.note);
            if missing > 0 {
                out[0].warnings.insert(
                    0,
                    format!("求人票を {missing} 件読めませんでした。下の数に入っていません。"),
                );
            }
            Ok(out)
        })
    }
}

// ---------------------------------------------------------------------------
// 組み立て（純粋。読むのは rows だけ）
// ---------------------------------------------------------------------------

/// 求人 1 件と、その求人に対する掲載前の確認の記録（保存された値）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    pub listing: ListingRow,
    /// 掲載前の確認の対象か（[`is_target`]）
    pub target: bool,
    pub record: Option<FlowRecordValue>,
    /// 「直しが要る」の記録（確認の記録があれば見ない）
    pub fix: Option<FlowRecordValue>,
}

/// 同じ求人名が 2 つあることもあるので、欄の名前に求人の番号を添える。
fn row_label(l: &ListingRow) -> String {
    if l.title.is_empty() {
        format!("求人 {}", l.id)
    } else {
        format!("{}（求人 {}）", l.title, l.id)
    }
}

/// 下書きを組み立てる。確認した記録は、確認した日と、押した人・時刻を出す。
/// `unread` は HR_HR 側の記録を読めなかったとき（記録が無いとは言えない）。
pub fn assemble(task: &FlowTask, rows: &[Row], truncated: bool, unread: bool) -> Vec<FlowDraft> {
    let portal = deep_link::hubspot_portal_id();
    let mut warnings: Vec<String> = Vec::new();
    if truncated {
        warnings.push(format!(
            "求人が {MAX_LISTINGS} 件を超えています。最初の {MAX_LISTINGS} 件だけ見ています"
        ));
    }
    if rows.is_empty() {
        warnings.push(format!("{}。", super::super::detect::NO_CHECK_LISTING));
    }
    let mut unreadable = 0;
    let mut confirmed = 0;
    let targets = rows.iter().filter(|r| r.target).count();
    let old_live = (rows.iter())
        .filter(|r| !r.target && r.listing.status == LIVE)
        .count();
    // 数えなかった求人の内訳（無ければ空）
    let left_out = {
        let ended = rows.len() - targets - old_live;
        let mut parts = Vec::new();
        if ended > 0 {
            parts.push(format!("{NOT_TARGET_STATUS}の {ended} 件"));
        }
        if old_live > 0 {
            parts.push(format!("前から公開中の {old_live} 件"));
        }
        parts.join("・")
    };
    let mut fields = Vec::with_capacity(rows.len() + 1);
    for row in rows {
        if !row.target {
            let why = if row.listing.status == LIVE {
                "この契約より前に公開した求人"
            } else {
                NOT_TARGET_STATUS
            };
            fields.push(FlowDraftField {
                label: row_label(&row.listing),
                current: Some(format!("対象外（{why}）")),
                proposed: None,
                source: "HubSpot の求人票の kyuujin_status".into(),
            });
            continue;
        }
        let (state, next) = match &row.record {
            None if unread => (
                "読めませんでした".to_string(),
                "少し待ってから作り直してください".to_string(),
            ),
            None if row.fix.is_some() => (
                "直しが要る".to_string(),
                "今の求人を直してから、「掲載前の検査」の欄で「掲載前の確認をした」を押します"
                    .to_string(),
            ),
            None => (
                "記録なし".to_string(),
                "CS が「掲載前の検査」の欄で「掲載前の確認をした」を押します".to_string(),
            ),
            Some(r) => match confirmed_day(r) {
                None => {
                    unreadable += 1;
                    (
                        "記録が読めません".to_string(),
                        "少し待ってから作り直してください".to_string(),
                    )
                }
                Some(day) => {
                    confirmed += 1;
                    let who = if r.by.trim().is_empty() {
                        String::new()
                    } else {
                        format!("・{}", r.by.trim())
                    };
                    let at = if r.at.trim().is_empty() {
                        String::new()
                    } else {
                        format!("・{}", r.at.trim())
                    };
                    (
                        format!("確認済み（{day}{who}{at}）"),
                        "媒体に入稿します（公開は人が押します）".to_string(),
                    )
                }
            },
        };
        fields.push(FlowDraftField {
            label: row_label(&row.listing),
            current: Some(state),
            proposed: Some(next),
            source: "HR_HR の記録（flow_records の prepublish_ok）".into(),
        });
    }
    if unread {
        warnings.push(
            "HR_HR 側の記録を読めませんでした。「確認済み」の数は、記録が入っていても 0 に見えることがあります。"
                .into(),
        );
    }
    if unreadable > 0 {
        warnings.push(format!(
            "記録が読めない求人が {unreadable} 件あります。確認済みとは扱いません。"
        ));
    }
    let mut all = vec![FlowDraftField {
        label: "確認済みの求人".into(),
        current: Some(if targets == 0 && !rows.is_empty() {
            format!("対象の求人がありません（{left_out}は数えない）")
        } else if targets == rows.len() {
            format!("{confirmed} / {targets} 件")
        } else {
            format!("{confirmed} / {targets} 件（{left_out}は数えない）")
        }),
        proposed: None,
        source: "HR_HR の記録（flow_records の prepublish_ok）".into(),
    }];
    all.extend(fields);

    let mut sources = vec![
        FlowDraftSource {
            label: "案件管理（求人の原稿）".into(),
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
    for row in rows.iter().take(MAX_LISTING_SOURCES) {
        sources.push(FlowDraftSource {
            label: row_label(&row.listing),
            url: Some(format!(
                "https://app.hubspot.com/contacts/{portal}/record/0-420/{}/",
                row.listing.id
            )),
            quote: None,
            at: None,
            audience: FlowAudience::Owner,
            deal_owner_only: false,
        });
    }
    if rows.len() > MAX_LISTING_SOURCES {
        warnings.push(format!(
            "求人が {} 件あります。求人ごとのリンクは最初の {MAX_LISTING_SOURCES} 件だけ出しています",
            rows.len()
        ));
    }

    vec![FlowDraft {
        id: "records".into(),
        kind: FlowDraftKind::Checklist,
        title: "掲載前の確認の記録（取引 + 求人ごと）".into(),
        body_text: Some(
            "「掲載前の確認をした」を押すと、確認した日と押した人・時刻が HR_HR の記録に残ります。\
             取り消すと記録は空に戻り、前の値は HR_HR の操作の記録に残ります。HubSpot には書きません。"
                .into(),
        ),
        fields: all,
        warnings,
        sources,
        ..Default::default()
    }]
}

#[cfg(test)]
#[path = "prepublish_tests.rs"]
mod tests;
