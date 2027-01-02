//! 流れの見張り役に渡す、案件ごとの掲載と応募の今。
//!
//! - [`zero_live`]: 運用中なのに掲載中の求人が 0 件の案件 (J22b)
//! - [`quiet_week`]: 掲載中の求人があるのに 7 日応募が無い案件 (J22c、D104)
//!
//! 材料は手元の控え (求人の索引と、次にやることの取引・応募の集計)。HubSpot を新しく読むのは、7 日応募なしの手がかり
//! ([`Works::read_clues`]) と掲載の知らせ ([`live_since`]) だけで、項目の変更履歴をプロセス内に覚える。
//! 決まりは下書き (`flow/drafts/no_live_listing`・`quiet_week`) とそろえる。確かめられない案件は出さず、
//! 件数だけを返す (「0 件」と「分からない」を取り違えない)。応募者の名前は読まない。
use super::*;
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// 応募の集計・求人の索引がこれより古ければ、何も言わない (仮)
const TOO_OLD: chrono::Duration = chrono::Duration::hours(24);
/// 応募の集計がこれより古ければ、いつの分かを添える (集計は 60 分ごとに作り直す。仮)
const OLD: chrono::Duration = chrono::Duration::hours(3);
/// 求人の索引がこれより古ければ、いつの分かを添える。索引は 6 時間ごとに作り直す作りなので、
/// 応募の集計と同じ 3 時間で見ると、何も止まっていなくても毎回後半の 3 時間に注意が出る (仮)
const INDEX_OLD: chrono::Duration = chrono::Duration::hours(7);
/// 掲載が終わった日からこの日数がたつまで出さない (終了が後で取り消されることがある。48 時間)
const CONFIRM_DAYS: i64 = 2;
/// HubSpot の求人の段階に、入った日時が残り始めた日。終了した求人に日時が無ければ、この日までに終わっている
const STAGE_DATES_FROM: NaiveDate = match NaiveDate::from_ymd_opt(2026, 11, 20) {
    Some(d) => d,
    None => unreachable!(),
};
/// 取り込みが止まっているか (案件管理の「掲載の動き」と同じ。便りの下書きもこれを使う)。リクロジは一覧の取り込みが
/// 無いので、止まっているとはみなさず、応募が無ければそのまま「応募なし」とする
pub(crate) use super::listing_status::{import_stopped, stop_days};
/// 応募があるかもしれない案件の、行の題に添える文の頭 (便りの下書きもこれで見分ける)
pub(crate) const MAYBE_MISSING: &str = "HubSpot に入っていない応募があるかもしれません";
/// 応募が無いとみなす日数 (回の日を含む)
const QUIET_DAYS: i64 = 7;

/// 納品管理の「継続済」
const RENEWED: &str = "66848546";

/// 見張り役の記録にする案件 1 件
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FeedDeal {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) pipeline: String,
    pub(crate) stage: String,
    pub(crate) consultant: String,
    pub(crate) owner: String,
    /// 契約開始日・契約満了日 (HubSpot の値のまま)
    pub(crate) term: (String, String),
    /// 契約種別 (続きの契約かの見分け)
    pub(crate) contract_type: String,
    /// 「継続済」へ移した日 (日本時間。継続済の契約だけ)
    pub(crate) renewed_on: Option<NaiveDate>,
}

/// 求人 1 件
#[derive(Clone, Debug, PartialEq, Eq)]
struct One {
    id: String,
    media: &'static str,
    state: State,
    started: Option<NaiveDate>,
    ended: Option<NaiveDate>,
    /// 媒体の一覧で最後に見た日 (リクロジは一覧の取り込みが無いので、いつも空)
    seen: Option<NaiveDate>,
    /// 始めた日・終わった日が空の求人の、HubSpot に入った日 (掲載中は、掲載中になった日のほうが後ならその日)
    created: Option<NaiveDate>,
    /// 終わった日が空の求人の、状態が終了に変わった日
    ended_since: Option<NaiveDate>,
}
/// 求人の掲載が終わった日
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    On(NaiveDate),
    /// この日までに終わっている
    By(NaiveDate),
    Unknown,
}
impl One {
    /// 掲載を始めた日。空なら HubSpot に入った日
    fn since(&self) -> Option<NaiveDate> {
        self.started.or(self.created)
    }
    /// 終わった日。空なら状態が終了に変わった日。HubSpot に入ったときから終了だった求人は、変わった日が無いので
    /// 「その日まで」とする
    fn end(&self) -> End {
        match (self.ended, self.created, self.ended_since) {
            (Some(d), ..) => End::On(d),
            (_, None, _) => End::Unknown,
            (_, Some(created), Some(d)) if d > created => End::On(d),
            (_, Some(created), Some(_)) => End::By(created),
            (_, Some(created), None) => End::By(created.max(STAGE_DATES_FROM)),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Live,
    Ended,
    Before,
    Unknown,
}

/// 案件 1 件の材料
#[derive(Clone, Debug, Default)]
struct Work {
    deal: FeedDeal,
    /// 運用中 (終わったステージ・紹介料・オプション・満了日を過ぎた契約を除く)
    operating: bool,
    /// 契約開始日。空なら期間の中とみなす
    starts: Option<NaiveDate>,
    company: Option<String>,
    listings: Vec<One>,
    /// 応募の集計 (無ければ数えられない)
    apps: Option<Apps>,
    /// 応募が来たことを顧客に知らせたメールの日 (手元に読めている分)
    told: BTreeSet<NaiveDate>,
    /// 取引の応募数の項目 (人が入れる) と、HubSpot の契約の始まりからの応募の数。項目のほうが多いときだけ
    short: Option<(usize, usize)>,
    /// 見る 7 日の間に、応募数の項目が増えた (`short` のある案件だけ確かめる)
    item_up: bool,
}
#[derive(Clone, Debug, Default)]
struct Apps {
    /// 集計したときの掲載中の求人・求人の全部
    live: usize,
    listings: usize,
    days: Vec<NaiveDate>,
    undated: usize,
}

impl Work {
    /// 契約が `day` までに始まっているか (D229。終わった契約は `operating` で外している)
    fn started_by(&self, day: NaiveDate) -> bool {
        self.starts.is_none_or(|s| s <= day)
    }
    fn live(&self) -> impl Iterator<Item = &One> {
        self.listings.iter().filter(|l| l.state == State::Live)
    }
    fn unreadable(&self) -> bool {
        self.listings.iter().any(|l| l.state == State::Unknown)
    }
    /// 索引に無い求人が付いている (状態を確かめられない)
    fn hidden(&self) -> bool {
        self.apps
            .as_ref()
            .is_some_and(|a| a.listings != self.listings.len())
    }
    /// HubSpot に入っていない応募があるかもしれない手がかり (`from` 以降の知らせのメール・その間に増えた応募数の項目)。
    /// 本当に無いかは決められないので、行は外さず題に添える。数が違うだけの案件は、便りの下書きの注意にだけ出す
    fn maybe_missing(&self, from: NaiveDate) -> Option<String> {
        let told: Vec<String> = (self.told.range(from..))
            .map(|d| d.format("%m/%d").to_string())
            .collect();
        let mut why = Vec::new();
        if !told.is_empty() {
            why.push(format!("応募の知らせのメールが {}", told.join("・")));
        }
        if let Some((item, hubspot)) = self.short.filter(|_| self.item_up) {
            why.push(format!(
                "応募数の項目が {} から増えて {item} 件・HubSpot {hubspot} 件",
                from.format("%m/%d")
            ));
        }
        (!why.is_empty()).then(|| format!("{MAYBE_MISSING}: {}", why.join("、")))
    }
}

/// 全部の案件と、応募の集計・求人の索引の時刻
pub(crate) struct Works {
    list: Vec<Work>,
    /// 応募の集計を作った時刻
    facts_at: DateTime<Utc>,
    /// 求人の索引を作った時刻 (読めなければ None)
    index_at: Option<DateTime<Utc>>,
    /// 7 日応募なしの注意に添える文
    pub(crate) clue_notes: Vec<String>,
}

/// 見つかった案件と、確かめられなかった案件の数
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    /// (案件, 始まりの日)
    pub(crate) deals: Vec<(FeedDeal, NaiveDate)>,
    pub(crate) unknown: usize,
    /// 案件の番号 → 行の題に添える文
    pub(crate) hints: BTreeMap<String, String>,
}

/// 手元の控えを読む。まだ無い・古すぎるときは、人に見せる理由
pub(crate) async fn works(service: &JobReadService) -> Result<Works, String> {
    let view = owner_todo::work_view(service).await;
    let index = service.listing_index.state.read().await.snapshot.clone();
    let snapshot = view.snapshot.filter(|s| s.complete && !view.partial);
    let built = |at: &str| {
        DateTime::parse_from_rfc3339(at)
            .ok()
            .map(|t| t.with_timezone(&Utc))
    };
    let (Some(snapshot), Some(facts_at), Some(index)) = (snapshot, view.facts_built_at, index)
    else {
        return Err("求人と応募の集計がまだ終わっていません".into());
    };
    let index_at = built(&index.built_at);
    let as_of = index_at.map_or(facts_at, |t| t.min(facts_at));
    let now = Utc::now();
    if now - as_of > TOO_OLD {
        return Err(format!(
            "求人と応募の集計が {} の分で古いため、確かめられません",
            jst_text(as_of)
        ));
    }
    let today = owner_todo::today(now);
    let day = |v: &Option<String>| v.as_deref().and_then(cs::date10);
    let mut by_deal: BTreeMap<&str, Vec<One>> = BTreeMap::new();
    for l in &index.records {
        let spare = l.spare_dates.as_ref();
        let one = One {
            id: l.id.clone(),
            media: l.media,
            state: match l.publication_status.as_deref() {
                Some("掲載中") => State::Live,
                Some("掲載終了") => State::Ended,
                Some("掲載前") => State::Before,
                _ => State::Unknown,
            },
            started: day(&l.listing_started_on),
            ended: day(&l.listing_ended_on),
            seen: listing_status::day(l.last_csv_detected_at.as_deref())
                .and_then(|d| cs::date10(&d)),
            created: spare.and_then(|s| day(&s.created_on)),
            ended_since: spare.and_then(|s| day(&s.ended_since)),
        };
        for id in &l.deal_ids {
            by_deal.entry(id).or_default().push(one.clone());
        }
    }
    let mut told = service.report_mails.report_days();
    let list = snapshot
        .deals
        .iter()
        .filter(|(_, d)| listings::is_delivery(d.record.value("pipeline")))
        .map(|(id, d)| {
            let deal = feed_deal(id, d);
            Work {
                told: told.remove(id).unwrap_or_default(),
                short: (snapshot.facts.get(id)).and_then(|f| {
                    let from = d.record.value("contract_start_date").and_then(cs::date10);
                    short_of(d.record.value("oubo")?, from, &f.days, f.unknown_dates)
                }),
                item_up: false,
                operating: is_operating(&deal, d, today),
                starts: d.record.value("contract_start_date").and_then(cs::date10),
                company: snapshot.companies.get(id).map(|c| c.0.clone()),
                listings: by_deal.remove(id.as_str()).unwrap_or_default(),
                apps: snapshot.facts.get(id).and_then(|f| {
                    Some(Apps {
                        live: f.live,
                        listings: f.listings?,
                        days: f.days.clone(),
                        undated: f.unknown_dates,
                    })
                }),
                deal,
            }
        })
        .collect();
    Ok(Works {
        list,
        facts_at,
        index_at,
        clue_notes: Vec::new(),
    })
}

/// 次の MTG の予定日が分かる案件 (画面の「MTG の前の確かめ」と同じ予定) と、予定を読めなかった所 (J22d)
pub(crate) async fn next_mtg(
    service: &JobReadService,
) -> Result<(Vec<(FeedDeal, NaiveDate)>, Vec<String>), String> {
    let (dates, gaps) = mtg_reminder::next_dates(service)
        .await
        .map_err(|e| match e {
            ToolError::Preparing => "取引の一覧がまだ読めていません".to_string(),
            ToolError::Cannot(why) => why,
            ToolError::Read(_) => "HubSpot を読めませんでした".to_string(),
        })?;
    let (_, snapshot) = owner_todo::held(service)
        .await
        .ok_or("取引の一覧がまだ読めていません")?;
    let deals = dates
        .into_iter()
        .filter_map(|(id, day)| Some((feed_deal(&id, snapshot.deals.get(&id)?), day)))
        .collect();
    Ok((deals, gaps))
}

/// 運用中の案件 (終わったステージ・紹介料・オプション・満了日を過ぎた契約を除く)。案件の番号 → 案件
pub(crate) async fn operating(
    service: &JobReadService,
) -> Result<BTreeMap<String, FeedDeal>, String> {
    let (_, snapshot) = owner_todo::held(service)
        .await
        .ok_or("取引の一覧がまだ読めていません")?;
    let today = owner_todo::today(Utc::now());
    Ok(snapshot
        .deals
        .iter()
        .filter(|(_, d)| listings::is_delivery(d.record.value("pipeline")))
        .map(|(id, d)| (feed_deal(id, d), d))
        .filter(|(deal, d)| is_operating(deal, d, today))
        .map(|(deal, _)| (deal.id.clone(), deal))
        .collect())
}

/// 「継続済」へ移した契約 (D258)。移した日が分からないもの・紹介料・オプションは除く
pub(crate) async fn renewed(
    service: &JobReadService,
) -> Result<BTreeMap<String, FeedDeal>, String> {
    let (_, snapshot) = owner_todo::held(service)
        .await
        .ok_or("取引の一覧がまだ読めていません")?;
    Ok(snapshot
        .deals
        .iter()
        .filter(|(_, d)| listings::is_delivery(d.record.value("pipeline")))
        .map(|(id, d)| (id.clone(), feed_deal(id, d)))
        .filter(|(_, d)| d.renewed_on.is_some() && !cs::is_excluded_deal(&d.name, &d.stage))
        .collect())
}

fn is_operating(deal: &FeedDeal, d: &owner_todo::WorkDeal, today: NaiveDate) -> bool {
    let over = (d.assignment.contract_expiration_date.as_deref())
        .and_then(cs::date10)
        .is_some_and(|end| end < today);
    !owner_todo::ENDED_STAGES.contains(&deal.stage.as_str())
        && !cs::is_excluded_deal(&deal.name, &deal.stage)
        && !over
}

/// 初めて掲載中になった求人の、その日時 (D217・D253)。案件の番号 → 日時の全部
pub(crate) struct LiveSince {
    pub(crate) by_deal: BTreeMap<String, Vec<DateTime<Utc>>>,
    /// 索引が古い・出し直しを見分けられないときの注意
    pub(crate) notes: Vec<String>,
}

/// `from` 以降に初めて掲載中になった求人。番号だけが変わった載せ替えは求人の一覧 (索引) で、
/// 止めた求人の出し直しは状態の変更履歴で外す
pub(crate) async fn live_since(
    service: &JobReadService,
    operating: &BTreeMap<String, FeedDeal>,
    from: NaiveDate,
) -> Result<LiveSince, String> {
    let index = (service.listing_index.state.read().await.snapshot.clone())
        .ok_or("求人の一覧がまだできていません")?;
    let at = DateTime::parse_from_rfc3339(&index.built_at)
        .map_err(|_| "求人の一覧の時刻が読めません")?
        .with_timezone(&Utc);
    let now = Utc::now();
    if now - at > TOO_OLD {
        return Err(format!(
            "求人の一覧が {} の分で古いため、確かめられません",
            jst_text(at)
        ));
    }
    // この項目を足す前に作った一覧では、いつ掲載中になったかが分からない
    if !super::has_live_since(&index) {
        return Err("求人の一覧を作り直しています".into());
    }
    let moved = replaced(&index.records);
    let mut new: Vec<(&str, &str, DateTime<Utc>)> = Vec::new();
    for l in &index.records {
        let since = (l.spare_dates.as_ref())
            .filter(|_| l.publication_status.as_deref() == Some("掲載中"))
            .and_then(|s| DateTime::parse_from_rfc3339(s.live_since.as_deref()?).ok());
        if let (Some(since), Some(deal)) = (
            since,
            owner_deal(&l.deal_ids, l.current_deal.as_deref(), operating),
        ) {
            let day = since
                .with_timezone(&crate::flow::detect::jst())
                .date_naive();
            if day >= from && !moved.contains(l.id.as_str()) {
                new.push((&l.id, deal, since.with_timezone(&Utc)));
            }
        }
    }
    let mut notes = Vec::new();
    if now - at > INDEX_OLD {
        notes.push(format!(
            "求人の一覧は {} の分です（新しい一覧がまだできていません）",
            jst_text(at)
        ));
    }
    let hs = service.hubspot().background();
    let again = match live_again(&hs, new.iter().map(|(id, _, at)| (*id, *at))).await {
        Ok(ids) => ids,
        Err(_) => {
            notes.push(
                "求人の状態の変更履歴を読めなかったので、止めた求人の出し直しが混じることがあります"
                    .into(),
            );
            BTreeSet::new()
        }
    };
    let mut by_deal: BTreeMap<String, Vec<DateTime<Utc>>> = BTreeMap::new();
    for (_, deal, since) in new.iter().filter(|(id, _, _)| !again.contains(*id)) {
        (by_deal.entry(deal.to_string()).or_default()).push(*since);
    }
    Ok(LiveSince { by_deal, notes })
}

/// 前の求人が終わってからこの日数までに公開した求人を、載せ替えとみなす (仮。D255)
const REPLACED_DAYS: i64 = 7;

/// 番号だけが変わった載せ替え (D253): 媒体・アカウント・題名・場所が同じ求人が先に公開されていて、
/// 同じ案件に付いているか、終わってから [`REPLACED_DAYS`] 日以内に公開したもの (D255)。
/// 別の拠点・再契約の新しい求人を黙って落とさないよう、場所・アカウント・終わった日の分からないものは載せ替えとしない
fn replaced(records: &[listings::Listing]) -> BTreeSet<&str> {
    let mut groups: BTreeMap<moves::SameKey<'_>, Vec<&listings::Listing>> = BTreeMap::new();
    for l in records {
        let shown = matches!(l.publication_status.as_deref(), Some("掲載中" | "掲載終了"));
        if let Some(key) = moves::same_key(l).filter(|_| shown) {
            groups.entry(key).or_default().push(l);
        }
    }
    let age = |l: &listings::Listing| (l.id.len(), l.id.clone());
    let mut out = BTreeSet::new();
    for group in groups.values().filter(|g| g.len() > 1) {
        for l in group {
            let older = group.iter().any(|o| {
                age(o) < age(l)
                    && (o.deal_ids.iter().any(|d| l.deal_ids.contains(d)) || just_ended(o, l))
            });
            if older {
                out.insert(l.id.as_str());
            }
        }
    }
    out
}

/// `new` が、`old` の終わった日から [`REPLACED_DAYS`] 日以内に公開されたか
fn just_ended(old: &listings::Listing, new: &listings::Listing) -> bool {
    let spare = |l: &listings::Listing| l.spare_dates.clone().unwrap_or_default();
    let since = (spare(new).live_since)
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|t| t.with_timezone(&crate::flow::detect::jst()).date_naive());
    let ended = (old.publication_status.as_deref() == Some("掲載終了"))
        .then(|| cs::date10(old.listing_ended_on.as_deref().unwrap_or_default()))
        .flatten()
        .or_else(|| cs::date10(&spare(old).ended_since?));
    new.account_id.is_some()
        && new.prefecture.is_some()
        && (since.zip(ended))
            .is_some_and(|(s, e)| (0..=REPLACED_DAYS).contains(&(s - e).num_days()))
}

/// 状態の変更履歴 (`propertiesWithHistory` の並び) で、公開中になったのが 2 回目以降か
fn was_live_before(history: &Value) -> bool {
    let mut all: Vec<(&str, &str)> = (history.as_array().into_iter())
        .flatten()
        .filter_map(|e| Some((e["timestamp"].as_str()?, e["value"].as_str().unwrap_or(""))))
        .collect();
    all.sort_unstable();
    all.dedup_by_key(|e| e.1);
    all.iter().filter(|e| e.1 == "公開中").count() > 1
}

/// 止めた後に出し直した求人。求人と公開中になった日時が同じものは読み直さない (50 件ごとに 1 回)
async fn live_again<'a>(
    hs: &crate::hubspot::HubSpotClient,
    ids: impl Iterator<Item = (&'a str, DateTime<Utc>)>,
) -> Result<BTreeSet<String>, crate::hubspot::HubSpotError> {
    type Held = BTreeMap<(String, DateTime<Utc>), bool>;
    static HELD: Mutex<Held> = Mutex::new(BTreeMap::new());
    let want: Vec<(String, DateTime<Utc>)> = ids.map(|(id, at)| (id.to_string(), at)).collect();
    let mut known: Held = HELD.lock().map(|h| h.clone()).unwrap_or_default();
    known.retain(|k, _| want.contains(k));
    let unread: Vec<String> = (want.iter())
        .filter(|k| !known.contains_key(*k))
        .map(|(id, _)| id.clone())
        .collect();
    if !unread.is_empty() {
        let status = ["kyuujin_status"];
        let rows = (hs.batch_read_with_history("0-420", &unread, &status, &status)).await?;
        for r in &rows {
            let Some(key) = want.iter().find(|(id, _)| r["id"].as_str() == Some(id)) else {
                continue;
            };
            let again = was_live_before(&r["propertiesWithHistory"]["kyuujin_status"]);
            known.insert(key.clone(), again);
        }
        if let Ok(mut h) = HELD.lock() {
            h.clone_from(&known);
        }
    }
    Ok((known.into_iter())
        .filter(|(_, again)| *again)
        .map(|((id, _), _)| id)
        .collect())
}

/// 求人 1 件を知らせる案件を 1 つに決める: 今の契約、無ければ付いている運用中の案件のうち一番新しいもの
/// (契約を更新した案件で、同じ求人を 2 つの案件から知らせないため)
fn owner_deal<'a>(
    ids: &'a [String],
    current: Option<&'a str>,
    operating: &BTreeMap<String, FeedDeal>,
) -> Option<&'a str> {
    let on = |id: &&str| operating.contains_key(*id);
    current.filter(on).or_else(|| {
        (ids.iter().map(String::as_str))
            .filter(on)
            .max_by_key(|id| (id.len(), *id))
    })
}

/// 応募数の項目 (`item`) が、HubSpot の契約の始まり (`from`) からの応募の数 (応募日の無い応募も入れる) より多いときの、両方の数
pub(crate) fn short_of(
    item: &str,
    from: Option<NaiveDate>,
    days: &[NaiveDate],
    undated: usize,
) -> Option<(usize, usize)> {
    let item = item.trim().parse::<f64>().ok()?;
    let hubspot = undated
        + (days.iter())
            .filter(|d| from.is_none_or(|from| **d >= from))
            .count();
    (item.is_finite() && item > hubspot as f64).then_some((item as usize, hubspot))
}

/// 応募数の項目の変更履歴 (`propertiesWithHistory` の並び) で、`from` の 0 時より前の値より今の値が大きいか
fn went_up(history: &Value, from: NaiveDate) -> bool {
    let mut all: Vec<(DateTime<chrono::FixedOffset>, f64)> = (history.as_array().into_iter())
        .flatten()
        .filter_map(|e| {
            let at = DateTime::parse_from_rfc3339(e["timestamp"].as_str()?).ok()?;
            let n = e["value"].as_str().unwrap_or("").trim().parse();
            Some((
                at.with_timezone(&crate::flow::detect::jst()),
                n.unwrap_or(0.0),
            ))
        })
        .collect();
    all.sort_by_key(|e| std::cmp::Reverse(e.0));
    let before = all
        .iter()
        .find(|e| e.0.date_naive() < from)
        .map_or(0.0, |e| e.1);
    all.first().is_some_and(|e| e.1 > before)
}

/// `ids` の取引のうち、`from` から応募数の項目が増えたもの。同じ日は読み直さない
async fn items_up(
    hs: &crate::hubspot::HubSpotClient,
    ids: Vec<String>,
    from: NaiveDate,
    today: NaiveDate,
) -> Result<BTreeSet<String>, crate::hubspot::HubSpotError> {
    type Held = ((NaiveDate, NaiveDate), BTreeMap<String, bool>);
    static HELD: Mutex<Option<Held>> = Mutex::new(None);
    let key = (today, from);
    let mut known = (HELD.lock().ok())
        .and_then(|h| h.clone())
        .filter(|(k, _)| *k == key)
        .map_or_else(BTreeMap::new, |(_, m)| m);
    let unread: Vec<String> = (ids.iter())
        .filter(|id| !known.contains_key(*id))
        .cloned()
        .collect();
    if !unread.is_empty() {
        let rows = hs
            .batch_read_with_history("deals", &unread, &["oubo"], &["oubo"])
            .await?;
        known.extend(unread.into_iter().map(|id| (id, false)));
        for r in &rows {
            if let Some(id) = r["id"].as_str() {
                let up = went_up(&r["propertiesWithHistory"]["oubo"], from);
                known.insert(id.to_string(), up);
            }
        }
        if let Ok(mut h) = HELD.lock() {
            *h = Some((key, known.clone()));
        }
    }
    Ok((ids.into_iter())
        .filter(|id| known.get(id) == Some(&true))
        .collect())
}

fn feed_deal(id: &str, d: &owner_todo::WorkDeal) -> FeedDeal {
    let v = |k| d.record.value(k).unwrap_or("").trim().to_string();
    FeedDeal {
        id: id.into(),
        name: v("dealname"),
        pipeline: v("pipeline"),
        stage: v("dealstage"),
        consultant: d.assignment.consultant.clone().unwrap_or_default(),
        owner: d.assignment.hubspot_owner_id.clone().unwrap_or_default(),
        term: (v("contract_start_date"), v("contract_expiration_date")),
        contract_type: v("contract_type"),
        renewed_on: (d.record.value("dealstage") == Some(RENEWED))
            .then(|| d.record.value(owner_todo::STAGE_ENTERED))
            .flatten()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&crate::flow::detect::jst()).date_naive()),
    }
}

fn jst_text(at: DateTime<Utc>) -> String {
    at.with_timezone(&crate::flow::detect::jst())
        .format("%m/%d %H:%M")
        .to_string()
}

impl Works {
    /// 集計が古いときの注意。応募の集計と求人の索引は作り直す間隔が違うので、別々の線で見る
    pub(crate) fn old_note(&self, now: DateTime<Utc>) -> Option<String> {
        let mut old = Vec::new();
        if now - self.facts_at > OLD {
            old.push(format!("応募の集計は {} の分", jst_text(self.facts_at)));
        }
        if let Some(at) = self.index_at.filter(|at| now - *at > INDEX_OLD) {
            old.push(format!("求人の一覧は {} の分", jst_text(at)));
        }
        (!old.is_empty())
            .then(|| format!("{}です（新しい集計がまだできていません）", old.join("、")))
    }
    pub(crate) fn zero_live(&self, today: NaiveDate) -> Found {
        zero_live(&self.list, today)
    }
    /// 案件に付いた求人の番号
    pub(crate) fn listing_ids(&self, deal_id: &str) -> Vec<String> {
        (self.list.iter())
            .filter(|w| w.deal.id == deal_id)
            .flat_map(|w| w.listings.iter().map(|l| l.id.clone()))
            .collect()
    }
    /// 7 日応募なしの手がかりを HubSpot から読む (背景の優先度)。読めなければ、応募数の項目は
    /// 「増えた」と言わない
    pub(crate) async fn read_clues(
        &mut self,
        service: &JobReadService,
        on: NaiveDate,
        today: NaiveDate,
    ) {
        let hs = service.hubspot().background();
        let found: BTreeSet<String> = (self.quiet_week(on, today).deals.into_iter())
            .map(|(d, _)| d.id)
            .collect();
        let ids: Vec<String> = (self.list.iter())
            .filter(|w| w.short.is_some() && found.contains(&w.deal.id))
            .map(|w| w.deal.id.clone())
            .collect();
        match items_up(&hs, ids, quiet_from(on), today).await {
            Ok(up) => {
                for w in &mut self.list {
                    w.item_up = up.contains(&w.deal.id);
                }
            }
            Err(_) => self.clue_notes.push(
                "応募数の項目の変更履歴を読めなかったので、HubSpot に入っていない応募の手がかりは一部だけです"
                    .into(),
            ),
        }
    }
    pub(crate) fn quiet_week(&self, on: NaiveDate, today: NaiveDate) -> Found {
        quiet_week(&self.list, on, today)
    }
    /// 会社ごとの、運用中の案件のコンサル担当 (1 人に決まる会社だけ)
    pub(crate) fn consultant_by_company(&self) -> BTreeMap<String, String> {
        let mut by: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for w in self.list.iter().filter(|w| w.operating) {
            if let Some(c) = &w.company {
                by.entry(c).or_default().insert(&w.deal.consultant);
            }
        }
        by.into_iter()
            .filter_map(|(c, who)| {
                let mut who = who.into_iter().filter(|x| !x.is_empty());
                match (who.next(), who.next()) {
                    (Some(one), None) => Some((c.to_string(), one.to_string())),
                    _ => None,
                }
            })
            .collect()
    }
}

/// 回の日 `on` で見る 7 日の、最初の日
fn quiet_from(on: NaiveDate) -> NaiveDate {
    on - chrono::Duration::days(QUIET_DAYS - 1)
}

/// 同じ会社の、ほかの契約 (会社が分からなければ None)
fn siblings<'a>(
    works: &'a [Work],
    by_company: &BTreeMap<&str, Vec<usize>>,
    w: &Work,
) -> Option<Vec<&'a Work>> {
    let all = by_company.get(w.company.as_deref()?)?;
    Some(
        all.iter()
            .map(|i| &works[*i])
            .filter(|o| o.deal.id != w.deal.id)
            .collect(),
    )
}

fn companies(works: &[Work]) -> BTreeMap<&str, Vec<usize>> {
    let mut out: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, w) in works.iter().enumerate() {
        if let Some(c) = &w.company {
            out.entry(c).or_default().push(i);
        }
    }
    out
}

/// 求人を一度は載せたのに、いま掲載中が 0 件の案件。始まりは、最後の求人の掲載が終わった日
fn zero_live(works: &[Work], today: NaiveDate) -> Found {
    let by_company = companies(works);
    let mut out = Found::default();
    for w in (works.iter()).filter(|w| w.operating && w.started_by(today)) {
        let ended: Vec<&One> = (w.listings.iter())
            .filter(|l| l.state == State::Ended)
            .collect();
        // 掲載中がある・まだ一度も載せていない
        if w.live().next().is_some() || w.apps.as_ref().is_some_and(|a| a.live > 0) {
            continue;
        }
        if ended.is_empty() && !w.unreadable() && !w.hidden() {
            continue;
        }
        let others = siblings(works, &by_company, w);
        // 更新した契約では、求人が前の契約に付いたままのことがある
        if others
            .iter()
            .flatten()
            .any(|o| o.live().next().is_some() || o.apps.as_ref().is_some_and(|a| a.live > 0))
        {
            continue;
        }
        let ends: Vec<End> = ended.iter().map(|l| l.end()).collect();
        let last = (ends.iter())
            .filter_map(|e| match e {
                End::On(d) => Some(*d),
                _ => None,
            })
            .max()
            // 終わった日の分からない求人が、それより後に終わったかもしれなければ決めない
            .filter(|last| {
                ends.iter().all(|e| match e {
                    End::On(_) => true,
                    End::By(d) => d <= last,
                    End::Unknown => false,
                })
            });
        let unsure = w.apps.is_none()
            || w.unreadable()
            || w.hidden()
            || others.is_none_or(|o| o.iter().any(|o| o.unreadable() || o.hidden()));
        match last {
            Some(last) if !unsure => {
                if (today - last).num_days() >= CONFIRM_DAYS {
                    // 契約の始まりより前に終わっていれば、契約の始まりから数える (D229)
                    let from = w.starts.map_or(last, |s| s.max(last));
                    out.deals.push((w.deal.clone(), from));
                }
            }
            _ => out.unknown += 1,
        }
    }
    out
}

/// 回の日 `on` までの 7 日 (と、その後今日まで) に応募が無い案件。始まりは `on`
fn quiet_week(works: &[Work], on: NaiveDate, today: NaiveDate) -> Found {
    let from = quiet_from(on);
    let recent = |w: &Work| (w.apps.as_ref()).is_some_and(|a| a.days.iter().any(|d| *d >= from));
    let unseen = |l: &One| import_stopped(l.media, l.seen, today);
    let by_company = companies(works);
    let mut out = Found::default();
    // 見る 7 日が、契約の期間に全部入っている案件だけ (D229)
    for w in (works.iter()).filter(|w| w.operating && w.started_by(from)) {
        let live = w.live().count();
        if live == 0 && w.apps.as_ref().is_none_or(|a| a.live == 0) {
            continue;
        }
        let others = siblings(works, &by_company, w);
        if recent(w) || others.iter().flatten().any(|o| recent(o)) {
            continue;
        }
        // 載せて 7 日たった求人がまだ無い。始めた日が分からない求人があれば、たったかを確かめられない
        if live > 0 && !w.live().any(|l| l.since().is_some_and(|d| d <= from)) {
            if w.live().any(|l| l.since().is_none()) {
                out.unknown += 1;
            }
            continue;
        }
        let counted = |w: &Work| w.apps.as_ref().is_some_and(|a| a.undated == 0);
        // 応募を数え切れている契約 (この案件・同じ会社のほかの契約) に付いている求人
        let in_counted: BTreeSet<&str> = (std::iter::once(w))
            .chain(others.iter().flatten().copied())
            .filter(|x| counted(x))
            .flat_map(|x| x.listings.iter().map(|l| l.id.as_str()))
            .collect();
        let own: BTreeSet<&str> = w.listings.iter().map(|l| l.id.as_str()).collect();
        let unsure = live == 0
            || !counted(w)
            || w.unreadable()
            || w.hidden()
            || w.live().any(unseen)
            || others.is_none_or(|o| {
                o.iter().any(|o| {
                    o.unreadable()
                        || o.hidden()
                        || o.live().any(|l| !own.contains(l.id.as_str()) && unseen(l))
                        // 集計のある契約は、応募を数え切れていること。集計の無い契約 (終わって日がたった契約など) は、
                        // 掲載中の求人が全部、数え切れている契約にも付いていればよい (応募はもう見てある)
                        || (o.apps.is_some() && !counted(o))
                        || o.live().any(|l| !in_counted.contains(l.id.as_str()))
                })
            });
        if unsure {
            out.unknown += 1;
        } else {
            if let Some(hint) = w.maybe_missing(from) {
                out.hints.insert(w.deal.id.clone(), hint);
            }
            out.deals.push((w.deal.clone(), on));
        }
    }
    out
}

#[cfg(test)]
#[path = "flow_feed_tests.rs"]
mod tests;
