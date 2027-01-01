//! `GET /api/crm/call-queue/recall` (架電一覧の中の「再架電日が来た」の並び。D195・D200)。
//!
//! - 対象: リクロジ受注管理_アポ前 (`default`) の、架電一覧で次回日を見て出すステージ (`queue_pipelines.rs` の `Due`)
//!   にいて、再架電日 (`risuto_saikadennbi`) が今日 (JST) 以前の取引。アポ前に残る次回架電日 (`bpo_13`) は
//!   BPO にあったときの値なので見ない (D200)。ステージの範囲は架電一覧のまま広げない。
//! - 外すもの: 架電一覧と同じ (架電禁止理由 `bpo_3`・ブロック理由 `bpo_4`・架電禁止先の印 (D201)・電話番号が無い)。
//! - 2 つに分ける (D200): 再架電日の当日以降に電話した記録が無い「まだかけていない」と、ある「かけたが、日付が古いまま」。
//!   電話した記録は、取引の架電日 (`risuto_kadennbi`)・最終架電日 (`bpo_20`)・最終コンタクト (`notes_last_contacted`) と、
//!   取引の担当者 (コンタクト) の発信の通話 (通話の記録が無いコンタクトは、コンタクトの最終コンタクト)。
//!   つながったかどうかは見ない。当日の発信は、再架電日を書いた時刻を読まないので「かけた」にする。
//!   担当者・通話を一部でも読めなかった取引は、まだかけていない分として黙って出さず「かけたかを確かめられていません」と添える。
//!   取引の最終コンタクト・担当者の最終コンタクトはメール・MTG も含むので、行には「連絡の記録があります」と出す。
//! - 並び: 再架電日の新しい順。まだかけていない分を出し終えたら、先頭から読み直して、かけた分だけを出す
//!   (「再契約の先」の一覧と同じ進め方。`mark`)。30 日より前の再架電日は別に読む (`old=1`。画面は折りたたむ)。
//! - 担当: 架電一覧と同じ (`owner` 未指定は、管理者 = 全員分、それ以外 = 自分)。
//! - HubSpot (読み取りだけ): 1 ページ 25 件につき Search 1 回・関連 3 回 (担当者の関連は、一部でも読めなければ失敗とみなす
//!   読み方でもう 1 回)・担当者と会社の batch read 2 回、
//!   コンタクトの最終コンタクトの batch read 1 回。最終コンタクトが再架電日以降のコンタクトだけ、
//!   通話の関連 1 回と通話の batch read (100 件ごと)。1 ページ目だけ、30 日より前の件数を数える Search 1 回。60 秒覚える。

use super::winback_queue::WinbackMark;
use super::*;
use crate::flow::detect::parse_hubspot_time;

/// 対象のパイプライン (リクロジ受注管理_アポ前)
pub(super) const RECALL_PIPELINE: &str = "default";
/// 再架電日
pub(super) const RECALL_PROP: &str = "risuto_saikadennbi";
/// 再架電時間 (行に添える)
const RECALL_TIME_PROP: &str = "saikadenn_zikan";
/// 電話した日として見る、取引の日付の項目 (架電日・最終架電日)
const CALL_DATE_PROPS: &[&str] = &["risuto_kadennbi", "bpo_20"];
/// 最終コンタクト (取引・コンタクトの両方にある日時)
const LAST_CONTACTED: &str = "notes_last_contacted";
const PAGE: u32 = 25;
/// 何日前までの再架電日を、折りたたまずに出すか (今日を含む。仮)
pub const RECENT_DAYS: i64 = 30;
pub(super) const RECALL_TTL: Duration = Duration::from_secs(60);
pub(super) const RECALL_MAX: usize = 200;
/// 1 つの取引で見るコンタクトの数・1 ページで読む通話の数の上限 (超えた分は確かめられていないとする)
const MAX_CONTACTS_PER_DEAL: usize = 10;
const MAX_CALLS_PER_PAGE: usize = 1_000;

/// 行に添える、再架電日の情報
#[derive(Debug, Clone, Serialize, TS)]
pub struct CallQueueRecall {
    /// 再架電日 (`YYYY-MM-DD`)
    pub recall_on: Option<String>,
    /// 再架電時間 (HubSpot の値のまま。時)
    pub recall_time: Option<String>,
    /// 再架電日の当日以降に電話したか
    pub status: RecallStatus,
    /// 再架電日の当日以降に、最後に連絡の記録がある日 (JST、`YYYY-MM-DD`。メール・MTG・着信のこともある)
    pub called_on: Option<String>,
    /// かける前に確かめること
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RecallStatus {
    /// まだかけていない
    NotCalled,
    /// かけたが、日付が古いまま
    Called,
    /// コンタクトを読めず、かけたかを確かめられていない (まだかけていない分と一緒に出す)
    Unverified,
}

/// このページで分けた・外した件数
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
pub struct RecallSummary {
    /// 再架電日のあとに電話したので、下の「かけたが、日付が古いまま」に回した
    pub called: u32,
    /// かけたかを確かめられていない
    pub unverified: u32,
    pub no_phone: u32,
    /// 架電禁止・ブロック・架電禁止先の印 (検索で外せなかった分)
    pub stopped: u32,
    /// 30 日より前の再架電日の件数 (1 ページ目だけ。かけた分も含む。数えられなければ null)
    pub older: Option<u32>,
    /// 1 日にかける数の目安 (「やること」の決まりの表と同じ。担当 1 人の、30 日以内の並びの 1 ページ目だけ。D247)
    pub daily_limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct RecallListResponse {
    pub items: Vec<CallQueueItem>,
    pub next_after: Option<u32>,
    pub next_mark: Option<WinbackMark>,
    /// 分けた・外した件数は `partial.recall`
    pub partial: CallQueuePartial,
    /// 実際に使った担当 (`all` / `me` / owner id)
    pub owner: String,
    pub generated_at: String,
}

/// 対象のステージ (架電一覧の決まりが `Due` のもの)
fn recall_stages() -> Vec<&'static str> {
    find_pipeline(RECALL_PIPELINE)
        .map(|p| {
            p.stages
                .iter()
                .filter(|(_, r)| *r == StageRule::Due)
                .map(|(id, _)| *id)
                .collect()
        })
        .unwrap_or_default()
}

/// 再架電日の範囲。`old` なら 30 日より前、そうでなければ今日を含む 30 日
fn range_filters(today_ms: i64, old: bool) -> Vec<Value> {
    let edge = today_ms - (RECENT_DAYS - 1) * DAY_MS;
    if old {
        vec![f_op(RECALL_PROP, "LT", &edge.to_string())]
    } else {
        vec![
            f_op(RECALL_PROP, "GTE", &edge.to_string()),
            f_op(RECALL_PROP, "LTE", &today_ms.to_string()),
        ]
    }
}

/// 1 ページの Search。条件の数 (6) に収まるだけ、架電禁止などを検索で外す (収まらない分は読んだ後に外す)
fn body(owner: Option<&Value>, today_ms: i64, old: bool, after: u32, limit: u32) -> Value {
    let mut fs = vec![f_in("dealstage", &recall_stages())];
    fs.extend(range_filters(today_ms, old));
    if let Some(o) = owner {
        fs.push(o.clone());
    }
    for p in ["bpo_3", "bpo_4", FORBIDDEN_PROP] {
        if fs.len() < 6 {
            fs.push(f_has(p, false));
        }
    }
    let mut props: Vec<String> = DEAL_PROPERTIES.iter().map(|p| p.to_string()).collect();
    props.extend(
        [RECALL_PROP, RECALL_TIME_PROP, LAST_CONTACTED]
            .iter()
            .chain(CALL_DATE_PROPS)
            .map(|p| p.to_string()),
    );
    let mut v = json!({
        "filterGroups": [{ "filters": fs }],
        "properties": props,
        "sorts": [{"propertyName": RECALL_PROP, "direction": "DESCENDING"}],
        "limit": limit,
    });
    if after > 0 {
        v["after"] = json!(after.to_string());
    }
    v
}

/// 日付の項目 (`YYYY-MM-DD`・UTC 0 時のミリ秒) の日
fn date_of(v: &str) -> Option<NaiveDate> {
    let ms = date_prop_ms(v)?;
    DateTime::<Utc>::from_timestamp_millis(ms).map(|t| t.date_naive())
}

/// 日時の項目の、日本時間の日
fn jst_day(v: &str) -> Option<NaiveDate> {
    let t = v.trim();
    if t.bytes().all(|b| b.is_ascii_digit()) && !t.is_empty() {
        let t = DateTime::<Utc>::from_timestamp_millis(t.parse().ok()?)?;
        return Some((t + chrono::Duration::hours(9)).date_naive());
    }
    parse_hubspot_time(t).map(|t| (t.with_timezone(&Utc) + chrono::Duration::hours(9)).date_naive())
}

/// 取引の側で、電話した日として見る日の一番新しいもの
fn deal_called_day(d: &HubSpotRecord) -> Option<NaiveDate> {
    let dates = CALL_DATE_PROPS
        .iter()
        .filter_map(|p| nz(d, p).and_then(|v| date_of(&v)));
    let contacted = nz(d, LAST_CONTACTED).and_then(|v| jst_day(&v));
    dates.chain(contacted).max()
}

/// コンタクトの側で電話した日 (コンタクト ID → 日)。読めなかったコンタクトは入らない
#[derive(Default)]
struct ContactCalls {
    /// 電話した日の一番新しいもの (通話の記録が無ければ、最終コンタクト)。電話していなければ None
    day: HashMap<String, Option<NaiveDate>>,
}

/// `need`: (コンタクト ID, そのコンタクトの取引の一番古い再架電日)。最終コンタクトが一番古い再架電日より前なら、
/// その後に記録した通話は無いので通話を読まない (最終コンタクトは、記録した通話でも動く)。
/// 読めなかったコンタクト (返ってこなかった・通話の一部が返ってこなかった) は `day` に入れず
/// (取引は「確かめられていません」になる)、失敗を返す (読めた分は使う)
async fn read_contact_calls(
    client: &HubSpotClient,
    need: &HashMap<String, NaiveDate>,
) -> (ContactCalls, Option<HubSpotError>) {
    let mut out = ContactCalls::default();
    if need.is_empty() {
        return (out, None);
    }
    let mut ids: Vec<String> = need.keys().cloned().collect();
    ids.sort();
    let contacts = match client.batch_read("contacts", &ids, &[LAST_CONTACTED]).await {
        Ok(c) => c,
        Err(e) => return (out, Some(e)),
    };
    let mut last: HashMap<String, Option<NaiveDate>> = HashMap::new();
    for c in &contacts {
        last.insert(
            c.id.clone(),
            nz(c, LAST_CONTACTED).and_then(|v| jst_day(&v)),
        );
    }
    // 返ってこなかったコンタクトは、電話したかを確かめられないので入れない
    let mut check: Vec<String> = Vec::new();
    for id in &ids {
        let since = need[id];
        match last.get(id) {
            Some(Some(d)) if *d >= since => check.push(id.clone()),
            Some(_) => {
                out.day.insert(id.clone(), None);
            }
            None => {}
        }
    }
    if check.is_empty() {
        return (out, None);
    }
    let calls_of = match client
        .batch_association_ids_complete("contacts", "calls", &check)
        .await
    {
        Ok(m) => m,
        Err(e) => return (out, Some(e)),
    };
    let mut call_ids: Vec<String> = calls_of.values().flatten().cloned().collect();
    call_ids.sort();
    call_ids.dedup();
    if call_ids.len() > MAX_CALLS_PER_PAGE {
        return (out, Some(HubSpotError::Decode("too many calls".into())));
    }
    let mut call_day: HashMap<String, Option<NaiveDate>> = HashMap::new();
    if !call_ids.is_empty() {
        let read = client
            .batch_read("calls", &call_ids, &["hs_timestamp", "hs_call_direction"])
            .await;
        let read = match read {
            Ok(r) => r,
            Err(e) => return (out, Some(e)),
        };
        for c in read {
            // 着信は電話したことにしない。向きの分からない通話は、かけた側に数える
            let inbound = nz(&c, "hs_call_direction").is_some_and(|d| d == "INBOUND");
            let day = if inbound {
                None
            } else {
                nz(&c, "hs_timestamp").and_then(|v| jst_day(&v))
            };
            call_day.insert(c.id.clone(), day);
        }
    }
    for id in check {
        let calls = calls_of.get(&id).map(Vec::as_slice).unwrap_or(&[]);
        // 通話の一部が返ってこなければ、確かめられないので入れない
        if calls.iter().any(|c| !call_day.contains_key(c)) {
            continue;
        }
        let day = if calls.is_empty() {
            // 通話の記録が無いコンタクトは、最終コンタクトの日 (メール・MTG も含む。D200)
            last.get(&id).copied().flatten()
        } else {
            calls
                .iter()
                .filter_map(|c| call_day.get(c).copied().flatten())
                .max()
        };
        out.day.insert(id, day);
    }
    (out, None)
}

/// 取引ごとの、再架電日の当日以降に電話した日。`Err(())` は確かめられなかった
fn called_day(
    deal: &HubSpotRecord,
    recall: Option<NaiveDate>,
    contacts: &[String],
    calls: Option<&ContactCalls>,
) -> Result<Option<NaiveDate>, ()> {
    let Some(recall) = recall else {
        return Ok(None);
    };
    let own = deal_called_day(deal).filter(|d| *d >= recall);
    let mut best = own;
    let mut unknown = false;
    for c in contacts {
        match calls.and_then(|cc| cc.day.get(c)) {
            Some(d) => best = best.max(d.filter(|d| *d >= recall)),
            None => unknown = true,
        }
    }
    match (best, unknown) {
        (Some(d), _) => Ok(Some(d)),
        (None, true) => Err(()),
        (None, false) => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
async fn read_page(
    client: &HubSpotClient,
    queue: &CallQueueState,
    owner: &ResolvedOwner,
    old: bool,
    after: u32,
    mark: WinbackMark,
    now: DateTime<Utc>,
) -> Result<RecallListResponse, Response> {
    let fail = |e: HubSpotError| -> Response {
        tracing::warn!(error_kind = e.error_kind(), "recall list read failed");
        hubspot_error_response(&e)
    };
    let today_ms = jst_today_ms(now);
    let v = client
        .search(
            "deals",
            body(owner.filter.as_ref(), today_ms, old, after, PAGE),
        )
        .await
        .map_err(fail)?;
    let page = parse_search(&v).map_err(fail)?;
    let stages = recall_stages();
    let mut summary = RecallSummary::default();
    let mut deals: Vec<HubSpotRecord> = Vec::new();
    for d in page.deals {
        let in_scope = !d.archived
            && nz(&d, "pipeline").as_deref() == Some(RECALL_PIPELINE)
            && nz(&d, "dealstage").is_some_and(|s| stages.contains(&s.as_str()));
        if !in_scope {
            continue;
        }
        if stopped(&d) {
            summary.stopped += 1;
            continue;
        }
        deals.push(d);
    }
    // 1 ページ目だけ、30 日より前の再架電日の件数を数える (画面は折りたたんで件数を出す)
    let first = after == 0 && mark == WinbackMark::Fresh && !old;
    let count_old = async {
        if !first {
            return None;
        }
        let mut b = body(owner.filter.as_ref(), today_ms, true, 0, 1);
        b["properties"] = json!(["hs_object_id"]);
        match client.search("deals", b).await {
            Ok(v) => v["total"]
                .as_u64()
                .map(|n| n.min(u64::from(u32::MAX)) as u32),
            Err(e) => {
                tracing::warn!(
                    error_kind = e.error_kind(),
                    "recall list: older count unavailable"
                );
                None
            }
        }
    };

    let mut partial = CallQueuePartial::default();
    let mut items = Vec::new();
    let ids: Vec<String> = deals.iter().map(|d| d.id.clone()).collect();
    // 電話したかを見る担当者は、一部でも読めなかったら失敗とみなす読み方で読む (行に出す担当者は今の一覧と同じ読み方)
    let strict = async {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        client
            .batch_association_ids_complete("deals", "contacts", &ids)
            .await
    };
    let (rel, older, defs, strict) = if ids.is_empty() {
        let (older, defs) = tokio::join!(count_old, queue.pipeline_defs(client));
        (Related::default(), older, defs, Ok(HashMap::new()))
    } else {
        let mut failed = Vec::new();
        let (rel, older, defs, strict) = tokio::join!(
            load_related(client, &ids, &mut failed),
            count_old,
            queue.pipeline_defs(client),
            strict
        );
        partial.failed = failed;
        (rel, older, defs, strict)
    };
    let strict: Option<HashMap<String, Vec<String>>> = match strict {
        Ok(m) => Some(m),
        Err(e) => {
            tracing::warn!(
                error_kind = e.error_kind(),
                "recall list: contact associations unavailable"
            );
            if !partial.failed.iter().any(|f| f == "associations") {
                partial.failed.push("associations".into());
            }
            None
        }
    };
    summary.older = older;
    let labels = defs.map(|d| stage_label_map(&d)).unwrap_or_default();
    if !deals.is_empty() {
        let recall_of = |d: &HubSpotRecord| nz(d, RECALL_PROP).and_then(|v| date_of(&v));
        // コンタクトごとに、その取引の一番古い再架電日 (それより前の最終コンタクトなら通話を読まない)
        let all_contacts = |d: &HubSpotRecord| -> Vec<String> {
            strict
                .as_ref()
                .and_then(|m| m.get(&d.id))
                .cloned()
                .unwrap_or_default()
        };
        let contacts_of = |d: &HubSpotRecord| -> Vec<String> {
            let mut v = all_contacts(d);
            v.truncate(MAX_CONTACTS_PER_DEAL);
            v
        };
        let mut need: HashMap<String, NaiveDate> = HashMap::new();
        for d in &deals {
            let Some(r) = recall_of(d) else { continue };
            // 取引の側だけで電話したと分かる取引は、コンタクトを読まない
            if deal_called_day(d).is_some_and(|c| c >= r) {
                continue;
            }
            for c in contacts_of(d) {
                need.entry(c).and_modify(|x| *x = (*x).min(r)).or_insert(r);
            }
        }
        let known = strict.is_some();
        let calls = if known {
            let (c, err) = read_contact_calls(client, &need).await;
            if let Some(e) = err {
                tracing::warn!(
                    error_kind = e.error_kind(),
                    "recall list: contact calls unavailable"
                );
                if !partial.failed.iter().any(|f| f == "calls") {
                    partial.failed.push("calls".into());
                }
            }
            Some(c)
        } else {
            None
        };
        let portal = hubspot_portal_id();
        for d in &deals {
            let recall = recall_of(d);
            let contacts = if known { contacts_of(d) } else { Vec::new() };
            let (status, called) = match called_day(d, recall, &contacts, calls.as_ref()) {
                Ok(Some(day)) => (RecallStatus::Called, Some(day)),
                Ok(None) if known => (RecallStatus::NotCalled, None),
                Ok(None) | Err(()) => (RecallStatus::Unverified, None),
            };
            let show = match mark {
                WinbackMark::Called => status == RecallStatus::Called,
                _ => status != RecallStatus::Called,
            };
            let Some(mut item) =
                build_item_for_scope(d, &rel, &labels, &portal, &mut summary.no_phone, false, &[])
            else {
                continue;
            };
            if !show {
                if mark != WinbackMark::Called {
                    summary.called += 1;
                }
                continue;
            }
            let mut notices = Vec::new();
            match status {
                RecallStatus::Called => notices.push(format!(
                    "再架電日の当日以降（{}）に連絡の記録があります。次の日付を入れ直してください",
                    called
                        .map(|d| d.format("%m/%d").to_string())
                        .unwrap_or_default()
                )),
                RecallStatus::Unverified => {
                    summary.unverified += 1;
                    notices.push(RECALL_UNVERIFIED.into());
                }
                RecallStatus::NotCalled => {}
            }
            if contacts.len() < all_contacts(d).len() {
                notices.push(format!(
                    "担当者が多いので、{MAX_CONTACTS_PER_DEAL} 人までの電話を見ています"
                ));
            }
            item.recall = Some(CallQueueRecall {
                recall_on: recall.map(|d| d.format("%Y-%m-%d").to_string()),
                recall_time: nz(d, RECALL_TIME_PROP),
                status,
                called_on: called.map(|d| d.format("%Y-%m-%d").to_string()),
                notices,
            });
            items.push(item);
        }
        partial.missing_contacts = items.iter().filter(|i| i.contact.is_none()).count() as u32;
        partial.missing_companies = items.iter().filter(|i| i.company.is_none()).count() as u32;
    }
    let more = page
        .next_after
        .filter(|n| n + u64::from(PAGE) <= SEARCH_WINDOW)
        .and_then(|n| u32::try_from(n).ok());
    let mark = match mark {
        WinbackMark::Fresh if summary.called > 0 => WinbackMark::Held,
        m => m,
    };
    let next = match (more, mark) {
        (Some(n), m) => Some((n, m)),
        // まだかけていない分を出し終えたら、先頭に戻ってかけた分を出す
        (None, WinbackMark::Held) => Some((0, WinbackMark::Called)),
        (None, _) => None,
    };
    if mark == WinbackMark::Called {
        // 分けた件数は 1 回目に数えてある
        summary.called = 0;
    }
    Ok(RecallListResponse {
        items,
        next_after: next.map(|(n, _)| n),
        next_mark: next.map(|(_, m)| m),
        partial: CallQueuePartial {
            recall: Some(summary),
            ..partial
        },
        owner: owner_label_of(&owner.key),
        generated_at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
    })
}

/// かけたかを確かめられなかった行に添える文
pub const RECALL_UNVERIFIED: &str = "かけたかを確かめられていません";

fn owner_label_of(key: &str) -> String {
    key.strip_prefix("id:").unwrap_or(key).to_string()
}

struct RecallQuery {
    after: u32,
    mark: WinbackMark,
    old: bool,
    fresh: bool,
    owner: OwnerParam,
}

/// `after`・`mark`・`old=1`・`owner` (`me` / `all` / `unassigned` / owner id)・`fresh=1` だけを受ける
fn parse_query(raw: &str) -> Result<RecallQuery, &'static str> {
    let url = reqwest::Url::parse(&format!("http://x/?{raw}")).map_err(|_| "query")?;
    let mut q = RecallQuery {
        after: 0,
        mark: WinbackMark::Fresh,
        old: false,
        fresh: false,
        owner: OwnerParam::Unspecified,
    };
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "after" => {
                q.after = v
                    .parse()
                    .ok()
                    .filter(|n: &u32| u64::from(*n) + u64::from(PAGE) <= SEARCH_WINDOW)
                    .ok_or("after")?;
            }
            "mark" => {
                q.mark = match v.as_ref() {
                    "fresh" => WinbackMark::Fresh,
                    "held" => WinbackMark::Held,
                    "called" => WinbackMark::Called,
                    _ => return Err("mark"),
                }
            }
            "old" if v == "1" => q.old = true,
            "fresh" if v == "1" => q.fresh = true,
            "owner" => {
                q.owner = match v.as_ref() {
                    "me" => OwnerParam::Me,
                    "all" => OwnerParam::All,
                    "unassigned" => OwnerParam::Unassigned,
                    id if is_valid_id(id) => OwnerParam::Id(id.to_string()),
                    _ => return Err("owner"),
                }
            }
            _ => return Err("query"),
        }
    }
    Ok(q)
}

pub(in crate::crm) async fn get_recall_list(
    session: Session,
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<CrmCtx>>,
    RawQuery(raw): RawQuery,
) -> Response {
    let principal =
        match rbac::authorize(&session, &state, &ctx.access, Some(RecordType::Deal)).await {
            Ok(p) => p,
            Err(denied) => return denied.into_response(),
        };
    let q = match parse_query(raw.as_deref().unwrap_or("")) {
        Ok(v) => v,
        Err(name) => return bad_param(name),
    };
    let Some(client) = state.crm_hubspot() else {
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "not_configured");
    };
    let role = rbac::resolve_role(&principal);
    let email = principal.email.clone().unwrap_or_default();
    let owner = effective_owner(&q.owner, role);
    let resolved = match resolve_owner(&client, &ctx, &owner, role, &email).await {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let now = ctx.queue.now();
    let key = (
        jst_today_ms(now),
        resolved.key.clone(),
        q.old,
        q.after,
        q.mark,
    );
    let one_person = matches!(owner, OwnerParam::Me | OwnerParam::Id(_));
    let limit = if one_person && !q.old && q.after == 0 && q.mark == WinbackMark::Fresh {
        (crate::flow::worker::FlowState::global().recall_daily_limit(state.audit.as_ref())).await
    } else {
        None
    };
    let with_limit = |mut page: RecallListResponse| {
        if let Some(s) = &mut page.partial.recall {
            s.daily_limit = limit;
        }
        Json(page).into_response()
    };
    if !q.fresh {
        if let Some(page) = ctx.queue.recall.get(&key) {
            cache_hit("call_queue_recall");
            return with_limit(page.as_ref().clone());
        }
    }
    cache_miss("call_queue_recall");
    let _slot = match super::super::routes::acquire_queue_slot(&ctx, &client).await {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let run = read_page(&client, &ctx.queue, &resolved, q.old, q.after, q.mark, now);
    match tokio::time::timeout(CRM_REQUEST_DEADLINE, run).await {
        Err(_) => timeout_response(),
        Ok(Err(resp)) => resp,
        Ok(Ok(page)) => {
            // 欠けのあるページは覚えない (次の要求で読み直す)
            if page.partial.failed.is_empty()
                && page
                    .partial
                    .recall
                    .as_ref()
                    .is_none_or(|r| r.unverified == 0)
            {
                ctx.queue.recall.insert(key, Arc::new(page.clone()));
            }
            with_limit(page)
        }
    }
}
