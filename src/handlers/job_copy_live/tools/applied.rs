//! 応募が来ている求人。
//!
//! 応募の日は、案件管理と同じく応募日（空なら記録が作られた日、日本時間）。氏名・電話・メールを読まないので、
//! 同じ人の 2 件目以降は除いていない（案件管理の画面は除く）。
use super::*;
use crate::hubspot::HubSpotError;

/// 1 回に読める期間の上限（日）。
pub(crate) const MAX_DAYS: i64 = 92;
/// 応募の読み取りを使い回す時間。同じ期間・その中に入る期間は HubSpot を読まない。
const APPS_TTL: Duration = Duration::from_secs(10 * 60);
/// 「応募受付」のステージ（一次対応・採用管理の 2 つのパイプライン）。
const RECEIVED: [&str; 2] = ["1343099551", "1480130154"];
/// コンサル側の「未対応案件」のステージ。
const UNHANDLED: &str = "1470659590";
/// HRハッカーの応募の記録が HubSpot に無い期間（2026-12-24 に確かめた）。
const HRH_GAP: ((i32, u32, u32), (i32, u32, u32)) = ((2026, 2, 1), (2026, 3, 31));

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ContractState {
    /// 契約中
    Active,
    /// 満了日は過ぎたが、ステージは契約中のまま
    Expired,
    /// 契約が終わった先
    Ended,
    /// 納品管理の契約に結び付いていない
    Unlinked,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct AppliedQuery {
    /// 期間 (YYYY-MM-DD)。無ければ直近 7 日と直近 30 日の両方。
    pub(crate) from: Option<String>,
    pub(crate) to: Option<String>,
    /// 担当コンサルの名前の一部。「me」は質問した本人。
    pub(crate) owner: Option<String>,
    /// 候補から選んだ担当。
    pub(crate) owner_id: Option<String>,
    pub(crate) company: Option<String>,
    pub(crate) occupation: Option<String>,
    /// hrh / airwork / reclogi
    pub(crate) media: Vec<String>,
    pub(crate) prefecture: Vec<String>,
    /// 空なら絞らない（答えの見出しは契約中の数）。
    pub(crate) contract: Vec<ContractState>,
    /// 掲載中 / 掲載終了
    pub(crate) publication: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
pub(crate) struct AppliedWindow {
    pub(crate) label: String,
    pub(crate) from: String,
    pub(crate) to: String,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, TS)]
pub(crate) struct AppliedCount {
    pub(crate) listings: usize,
    /// 求人ごとの応募の合計（2 つの求人に付いた応募は 2 回数える）。
    pub(crate) applications: usize,
    pub(crate) companies: usize,
    /// 段階が「応募受付」のままの数（一次対応の要否によらない）。
    pub(crate) received: usize,
    /// そのうち一次対応が「必要」のもの。
    pub(crate) received_needed: usize,
    /// コンサル側の「未対応案件」の数。
    pub(crate) unhandled: usize,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
pub(crate) struct AppliedGroup {
    pub(crate) contract: ContractState,
    /// `windows` と同じ順。
    pub(crate) counts: Vec<AppliedCount>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
pub(crate) struct AppliedRow {
    pub(crate) id: String,
    pub(crate) url: String,
    pub(crate) contract: ContractState,
    pub(crate) company: String,
    pub(crate) occupation: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) place: Option<String>,
    pub(crate) media: String,
    pub(crate) publication: Option<String>,
    /// `windows` と同じ順の応募の数。
    pub(crate) counts: Vec<usize>,
    pub(crate) last: String,
    pub(crate) owner: Option<String>,
    pub(crate) received: usize,
    pub(crate) unhandled: usize,
    pub(crate) expires: Option<String>,
    pub(crate) deal_name: Option<String>,
    pub(crate) deal_url: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
pub(crate) struct AppliedRelaxed {
    /// 外した条件（「職種「事務」」）。
    pub(crate) condition: String,
    pub(crate) listings: usize,
    pub(crate) applications: usize,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, TS)]
pub(crate) struct AppliedAnswer {
    /// 短い期間から順。
    pub(crate) windows: Vec<AppliedWindow>,
    pub(crate) groups: Vec<AppliedGroup>,
    pub(crate) rows: Vec<AppliedRow>,
    /// 担当の名前が複数の人に当たったとき。空でなければ数えていない。
    pub(crate) owner_choices: Vec<AskChoice>,
    /// 使った条件（画面に出す文）。
    pub(crate) conditions: Vec<String>,
    /// 答えの文に必ず出す、データの穴の断り。
    pub(crate) warning: Option<String>,
    pub(crate) notes: Vec<String>,
    /// 一覧（職種の区分・担当・取引先）に当たらず、使わなかった条件。
    pub(crate) unused: Vec<String>,
    /// 0 件のときは使った条件の全部、極端に少ないときは外すと大きく増える条件だけの、1 つ外した数
    /// （一番長い期間・契約の状態を問わない）。
    pub(crate) relaxed: Vec<AppliedRelaxed>,
    /// 会社名が取引先の一覧に当たったとき、ほかの条件を外した、その会社の応募の数（一番長い期間・契約の状態を問わない）。
    pub(crate) company_applications: Option<usize>,
    /// 機械・設備の運転なので、聞かれた職種（ドライバーなど）に含めなかった求人の数（ほかの条件には合うもの）。
    pub(crate) machine_listings: usize,
    /// その求人に書いてある言葉（「設備運転」など）。多い順に 5 つまで。
    pub(crate) machine_words: Vec<String>,
    /// 会社名として探した言葉が、取引先の一覧に無いときの理由。
    pub(crate) company_missing: Option<String>,
    /// 応募を読んだ時刻と、求人の一覧の時点。
    pub(crate) applications_at: String,
    pub(crate) listings_at: String,
}

/// 応募 1 件（ID・日・段階・結び付いた求人だけ）。
#[derive(Clone, Debug)]
struct App {
    day: NaiveDate,
    received: bool,
    needed: bool,
    unhandled: bool,
    listings: Vec<String>,
}
/// 応募を区切って読む日数。1970-01-01 から数えて切るので、違う期間の質問でも同じ区切りを使い回せる。
const PART_DAYS: i64 = 10;
/// 1 つの質問で同時に読む区切りの数。
const PARTS_AT_ONCE: usize = 4;
/// HubSpot を同時に呼ぶ数（プロセス全体）。直近の応募と古い応募で枠を分け、長い期間の質問が、
/// よく聞かれる直近 30 日の質問を待たせないようにする。どちらも「背景」の優先度で並ぶ。
const CALLS_AT_ONCE: usize = 6;
/// 覚えておく区切りの数（400 日分）。
const PARTS_KEPT: usize = 40;

/// 1 区切り分の応募。
struct Part {
    at: Instant,
    read_at: String,
    apps: Arc<Vec<App>>,
}
type Slot = Arc<tokio::sync::Mutex<Option<Part>>>;
/// 直近に読んだ応募。プロセス内だけ。
/// 鍵は区切りごとなので、長い期間を読んでいる間も、読み終えた区切りだけで足りる質問は待たない。
pub(in crate::handlers::job_copy_live) struct Cache {
    /// 区切りの番号 → 使った時刻と中身。
    parts: std::sync::Mutex<HashMap<i64, (Instant, Slot)>>,
    recent: tokio::sync::Semaphore,
    old: tokio::sync::Semaphore,
}
impl Default for Cache {
    fn default() -> Self {
        Self {
            parts: std::sync::Mutex::default(),
            recent: tokio::sync::Semaphore::new(CALLS_AT_ONCE),
            old: tokio::sync::Semaphore::new(CALLS_AT_ONCE),
        }
    }
}
impl Cache {
    fn slot(&self, part: i64) -> Slot {
        let mut parts = self
            .parts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = parts
            .entry(part)
            .or_insert_with(|| (Instant::now(), Slot::default()));
        entry.0 = Instant::now();
        let slot = entry.1.clone();
        while parts.len() > PARTS_KEPT {
            let Some(oldest) = parts.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| *k) else {
                break;
            };
            parts.remove(&oldest);
        }
        slot
    }
}

fn epoch_ms(day: NaiveDate) -> i64 {
    day.and_time(chrono::NaiveTime::MIN)
        .and_utc()
        .timestamp_millis()
}
/// 応募日（日付。UTC 0 時で持つ）が期間内か、応募日が空で作成日（日本時間）が期間内。
fn search_body(from: NaiveDate, to: NaiveDate, after: Option<&str>) -> Value {
    const JST_MS: i64 = 9 * 3600 * 1000;
    let mut body = json!({
        "filterGroups": [
            {"filters": [{"propertyName": "yingmuri", "operator": "BETWEEN",
                "value": epoch_ms(from).to_string(), "highValue": epoch_ms(to).to_string()}]},
            {"filters": [
                {"propertyName": "yingmuri", "operator": "NOT_HAS_PROPERTY"},
                {"propertyName": "hs_createdate", "operator": "BETWEEN",
                 "value": (epoch_ms(from) - JST_MS).to_string(),
                 "highValue": (epoch_ms(to + Days::new(1)) - JST_MS - 1).to_string()}
            ]}
        ],
        // 氏名・電話・メールは読まない。
        "properties": ["yingmuri", "hs_createdate", "hs_pipeline_stage", "ichijitaiounoumu"],
        "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
        "limit": 200
    });
    if let Some(after) = after {
        body["after"] = json!(after);
    }
    body
}
/// HubSpot を 1 回呼ぶ。`turn` の枠が空くまで待ち、混雑で断られたら少し待って 2 回まで呼び直す。
async fn call<T, F>(turn: &tokio::sync::Semaphore, read: impl Fn() -> F) -> Result<T, HubSpotError>
where
    F: std::future::Future<Output = Result<T, HubSpotError>>,
{
    let _turn = turn.acquire().await;
    for wait in [2, 4] {
        match read().await {
            Err(HubSpotError::Busy) => tokio::time::sleep(Duration::from_secs(wait)).await,
            done => return done,
        }
    }
    read().await
}
async fn fetch(
    service: &JobReadService,
    turn: &tokio::sync::Semaphore,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<App>, ToolError> {
    use futures::{StreamExt, TryStreamExt};
    /// 検索の 1 ページの件数。
    const PAGE: usize = 200;
    let page = |offset: usize| async move {
        let after = (offset > 0).then(|| offset.to_string());
        let body = search_body(from, to, after.as_deref());
        call(turn, || service.hs.search("0-421", body.clone()))
            .await
            .map_err(client_error)
    };
    let first = page(0).await?;
    let total = first["total"].as_u64().unwrap_or(0) as usize;
    if total > 10_000 {
        return Err(ToolError::Cannot(
            "この期間の応募が 1 万件を超えるため数えられません。期間を短くしてください。".into(),
        ));
    }
    // 続きの位置は件数なので、2 ページ目からは並べて読む。
    let rest: Vec<Value> = futures::stream::iter((PAGE..total).step_by(PAGE).map(page))
        .buffered(CALLS_AT_ONCE)
        .try_collect()
        .await?;
    let mut records: BTreeMap<String, Record> = BTreeMap::new();
    for data in std::iter::once(&first).chain(&rest) {
        let page: Page =
            serde::Deserialize::deserialize(data).map_err(|_| fail("hubspot_invalid_response"))?;
        records.extend(page.results.into_iter().map(|r| (r.id.clone(), r)));
    }
    let ids: Vec<String> = records.keys().cloned().collect();
    let links = |ids: Vec<String>| {
        async move {
            let read = || {
                service
                    .hs
                    .batch_association_ids_complete("0-421", "0-420", &ids)
            };
            match call(turn, read).await {
                Ok(map) => Ok(map.into_iter().collect::<BTreeMap<_, _>>()),
                // 読んでいる間に消えた応募が混ざると、まとめては読めない。1 件ずつの扱いがある方で読み直す。
                Err(HubSpotError::Decode(_)) => {
                    service.association_map("0-421", &ids, "0-420").await
                }
                Err(e) => Err(client_error(e)),
            }
        }
    };
    let ids: Vec<Vec<String>> = ids.chunks(500).map(<[String]>::to_vec).collect();
    let linked: Vec<BTreeMap<String, Vec<String>>> =
        futures::stream::iter(ids.into_iter().map(links))
            .buffered(CALLS_AT_ONCE)
            .try_collect()
            .await?;
    let mut linked: BTreeMap<String, Vec<String>> = linked.into_iter().flatten().collect();
    Ok(records
        .into_iter()
        .filter_map(|(id, r)| {
            let day = r
                .application_day()
                .and_then(|(d, _)| owner_todo::date(&d))?;
            let stage = r.value("hs_pipeline_stage").unwrap_or("");
            Some(App {
                day,
                received: RECEIVED.contains(&stage),
                needed: r.value("ichijitaiounoumu") == Some("必要"),
                unhandled: stage == UNHANDLED,
                listings: linked.remove(&id).unwrap_or_default(),
            })
        })
        .filter(|a| a.day >= from && a.day <= to)
        .collect())
}
/// 1 区切り分の応募。10 分以内に読んだものは使い回す。同じ区切りの同時の要求は 1 本にまとまる。
async fn part(service: &JobReadService, part: i64) -> Result<(Arc<Vec<App>>, String), ToolError> {
    let cache = &service.ask_applications;
    let slot = cache.slot(part);
    let mut slot = slot.lock().await;
    if let Some(p) = slot.as_ref().filter(|p| p.at.elapsed() < APPS_TTL) {
        return Ok((p.apps.clone(), p.read_at.clone()));
    }
    // 件数が多いので、HubSpot の順番待ちではほかの画面の操作を先に通す。
    let service = &JobReadService {
        hs: service.hs.background(),
        ..service.clone()
    };
    let from = NaiveDate::default() + chrono::Duration::days(part * PART_DAYS);
    let to = from + chrono::Duration::days(PART_DAYS - 1);
    let turn = if to >= today() - Days::new(30) {
        &cache.recent
    } else {
        &cache.old
    };
    let apps = Arc::new(fetch(service, turn, from, to).await?);
    let read_at = chrono::Utc::now().to_rfc3339();
    *slot = Some(Part {
        at: Instant::now(),
        read_at: read_at.clone(),
        apps: apps.clone(),
    });
    Ok((apps, read_at))
}
/// 期間を含む区切りの応募（期間の外の日も入っている）と、一番古い読み取りの時刻。
async fn applications(
    service: &JobReadService,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<(Vec<Arc<Vec<App>>>, String), ToolError> {
    use futures::{StreamExt, TryStreamExt};
    let number = |d: NaiveDate| (d - NaiveDate::default()).num_days().div_euclid(PART_DAYS);
    // 新しい区切りから読む。時間切れになっても、読み終えた区切りは次の質問で使える。
    let parts: Vec<(Arc<Vec<App>>, String)> =
        futures::stream::iter((number(from)..=number(to)).rev().map(|n| part(service, n)))
            .buffered(PARTS_AT_ONCE)
            .try_collect()
            .await?;
    let read_at = parts.iter().map(|(_, at)| at.clone()).min();
    Ok((
        parts.into_iter().map(|(apps, _)| apps).collect(),
        read_at.unwrap_or_default(),
    ))
}

/// 期間の応募 1 件ずつの日と、結び付いた求人（急に減った案件の知らせが使う）。応募者の中身は読まない。
/// 質問の画面の入れ物（[`Cache`]）は使わない。裏の計算が質問の画面の読み取りを待たせず、覚えた分も上書きしないため。
pub(crate) async fn days_of(
    service: &JobReadService,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<(NaiveDate, Vec<String>)>, ToolError> {
    let to = to.min(today());
    // 質問の画面の枠（直近・古い応募）も使わず、1 本ずつ読む。
    let turn = tokio::sync::Semaphore::new(1);
    let apps = fetch(service, &turn, from, to).await?;
    Ok(apps.into_iter().map(|a| (a.day, a.listings)).collect())
}

/// 数える期間。指定が無ければ直近 7 日と 30 日（今日を含む）。
fn windows(
    query: &AppliedQuery,
    today: NaiveDate,
) -> Result<Vec<(String, NaiveDate, NaiveDate)>, ToolError> {
    let last = |n: u64| (format!("直近{n}日"), today - Days::new(n - 1), today);
    if query.from.is_none() && query.to.is_none() {
        return Ok(vec![last(7), last(30)]);
    }
    let day = |v: &Option<String>| v.as_deref().and_then(owner_todo::date);
    let to = day(&query.to).unwrap_or(today).min(today);
    let from = day(&query.from).unwrap_or(to);
    if from > to {
        return Err(ToolError::Cannot(
            "期間の始まりが終わり（または今日）より後になっています。".into(),
        ));
    }
    let days = (to - from).num_days() + 1;
    if days > MAX_DAYS {
        return Err(ToolError::Cannot(format!(
            "一度に数えられる期間は {MAX_DAYS} 日までです。期間を短くしてください。"
        )));
    }
    let label = if from == to {
        to.format("%-m/%-d").to_string()
    } else if to == today {
        format!("直近{days}日")
    } else {
        format!("{}〜{}", from.format("%-m/%-d"), to.format("%-m/%-d"))
    };
    Ok(vec![(label, from, to)])
}

fn squeeze(v: &str) -> String {
    let v: String = v.chars().filter(|c| !c.is_whitespace()).collect();
    ["さん", "氏", "様"]
        .iter()
        .find_map(|s| v.strip_suffix(s))
        .unwrap_or(&v)
        .to_owned()
}
/// 契約中の取引の担当コンサルのうち、名前にその言葉が入っている人。
fn owners_named<'a>(
    load: &HashMap<&str, usize>,
    owners: &'a [owner_todo::Owner],
    word: &str,
) -> Vec<&'a owner_todo::Owner> {
    let word = squeeze(word);
    owners
        .iter()
        .filter(|o| {
            !word.is_empty() && load.contains_key(o.id.as_str()) && squeeze(&o.name).contains(&word)
        })
        .collect()
}
/// 担当コンサルごとの、契約中の取引の数。
fn loads(base: &Base) -> HashMap<&str, usize> {
    let mut load = HashMap::new();
    for d in base.index.deals.iter().filter(|d| Base::active(d)) {
        if let Some(id) = d.assignment.consultant.as_deref() {
            *load.entry(id).or_default() += 1;
        }
    }
    load
}
/// 条件の言葉を、知っている一覧（職種の区分・担当・取引先）に当てる。
///
/// 当たらない職種は使わず、使わなかった条件として返す。担当と会社名は、取り違えて返ることがあるので、
/// もう片方の一覧にだけ当たるなら移す。会社名がどこにも当たらなければそのまま残し、0 件と理由を出す。
fn ground(
    base: &Base,
    owners: &[owner_todo::Owner],
    query: &AppliedQuery,
) -> (AppliedQuery, Vec<String>) {
    let mut q = query.clone();
    let mut unused = vec![];
    let load = loads(base);
    let company_known = |w: &str| base.index.deals.iter().any(|d| base.company_matches(d, w));
    let person_known = |w: &str| !owners_named(&load, owners, w).is_empty();
    if let Some(word) = q.company.clone() {
        if !company_known(&word) {
            if q.owner.is_none()
                && q.owner_id.is_none()
                && owners_named(&load, owners, &word).len() == 1
            {
                q.owner = q.company.take();
            } else if q.occupation.is_none()
                && occupation::of_text(&word).is_some()
                // その職種の求人が 1 件も無ければ、会社名のまま残して「見つからない」と答える（「林土木」など）。
                && occupation::core(&word)
                    .is_some_and(|w| base.index.records.iter().any(|r| occupation::matches(r, &w)))
            {
                q.occupation = q.company.take();
            }
        }
    } else if let Some(word) = q.owner.clone().filter(|w| w != "me") {
        // 「福島」のような短い名前は、会社名の一部にも当たるので移さない（担当が見つからないと答える）。
        if q.owner_id.is_none()
            && word.chars().count() > 4
            && !person_known(&word)
            && company_known(&squeeze(&word))
        {
            q.company = q.owner.take().map(|w| squeeze(&w));
        }
    }
    if let Some(word) = q.occupation.take() {
        match occupation::core(&word).filter(|w| occupation::known(&base.index.records, w)) {
            Some(core) => q.occupation = Some(core),
            None => unused.push(format!("職種「{word}」（求人の職種に無い言葉）")),
        }
    }
    (q, unused)
}

/// 会社名が取引先の一覧に当たらなかった理由。職種の言葉なら、その職種の求人が無いことも書く。
fn missing_reason(base: &Base, query: &AppliedQuery, word: &str) -> String {
    let no_job = query.occupation.is_none()
        && occupation::of_text(word).is_some()
        && !occupation::core(word).is_some_and(|w| {
            base.index
                .records
                .iter()
                .any(|r| occupation::matches(r, &w))
        });
    if no_job {
        "取引先の一覧に当たる会社が無く、職種としても、当たる求人がありません".into()
    } else {
        "取引先の一覧に、当たる会社がありません".into()
    }
}

/// 担当の名前 → 担当者。取引の担当コンサルになっている人の中から探す。
fn owner_of(
    query: &AppliedQuery,
    base: &Base,
    owners: &[owner_todo::Owner],
    email: &str,
) -> Result<Result<Option<owner_todo::Owner>, Vec<AskChoice>>, ToolError> {
    if let Some(id) = &query.owner_id {
        return owners
            .iter()
            .find(|o| &o.id == id)
            .cloned()
            .map(|o| Ok(Some(o)))
            .ok_or_else(|| ToolError::Cannot("選んだ担当が見つかりません。".into()));
    }
    let Some(word) = query
        .owner
        .as_deref()
        .map(squeeze)
        .filter(|w| !w.is_empty())
    else {
        return Ok(Ok(None));
    };
    let load = loads(base);
    let hits: Vec<&owner_todo::Owner> = if word == "me" {
        owners.iter().filter(|o| o.is_email(email)).collect()
    } else {
        owners_named(&load, owners, &word)
    };
    match hits.as_slice() {
        [one] => Ok(Ok(Some((*one).clone()))),
        [] if word == "me" => Err(ToolError::Cannot(
            "ログインしている方の担当者情報が見つかりません。担当の名前を入れて聞いてください。"
                .into(),
        )),
        [] => Err(ToolError::Cannot(format!(
            "担当コンサル「{word}」が見つかりません（契約中の取引を持つ人から探しました）。"
        ))),
        many => Ok(Err(many
            .iter()
            .map(|o| AskChoice {
                id: o.id.clone(),
                label: o.name.clone(),
                note: format!(
                    "契約中の取引 {}件",
                    load.get(o.id.as_str()).copied().unwrap_or(0)
                ),
            })
            .collect())),
    }
}

pub(crate) fn media_label(media: &str) -> &'static str {
    match media {
        "hrh" => "HRハッカー",
        "airwork" => "AirWork",
        _ => "リクロジ",
    }
}
pub(crate) fn contract_label(state: ContractState) -> &'static str {
    match state {
        ContractState::Active => "契約中",
        ContractState::Expired => "満了日は過ぎたが契約中のステージ",
        ContractState::Ended => "契約が終わった先",
        ContractState::Unlinked => "契約に結び付いていない",
    }
}

#[derive(Default)]
struct Tally {
    counts: Vec<usize>,
    received: Vec<usize>,
    needed: Vec<usize>,
    unhandled: Vec<usize>,
    last: Option<NaiveDate>,
}
/// 応募が来ている求人を数える。
pub(crate) async fn run(
    service: &JobReadService,
    query: &AppliedQuery,
    email: &str,
) -> Result<AppliedAnswer, ToolError> {
    let today = today();
    let windows = windows(query, today)?;
    let base = Base::load(service).await?;
    let owners = owner_todo::owners(service).await?;
    let (query, unused) = ground(&base, &owners, query);
    let owner = match owner_of(&query, &base, &owners, email)? {
        Ok(owner) => owner,
        Err(choices) => {
            return Ok(AppliedAnswer {
                owner_choices: choices,
                unused,
                ..Default::default()
            })
        }
    };
    let from = windows.iter().map(|w| w.1).min().unwrap_or(today);
    let to = windows.iter().map(|w| w.2).max().unwrap_or(today);
    let (apps, read_at) = applications(service, from, to).await?;
    let count = |query: &AppliedQuery, owner: Option<&owner_todo::Owner>| {
        count(
            &base,
            &owners,
            owner,
            query,
            &windows,
            &apps,
            read_at.clone(),
            today,
        )
    };
    let mut answer = count(&query, owner.as_ref());
    answer.unused = unused;
    if let Some(word) = &query.company {
        if base
            .index
            .deals
            .iter()
            .any(|d| base.company_matches(d, word))
        {
            let only = AppliedQuery {
                company: query.company.clone(),
                ..Default::default()
            };
            answer.company_applications = Some(totals(&count(&only, None)).1);
        }
    }
    // その会社に応募が無いなら、読み違いを疑わせる数は要らない。
    if answer.company_applications != Some(0) {
        answer.relaxed = relaxed(&answer, &query, owner.as_ref(), count);
        // 会社が一覧に当たっていて、その会社の求人を出せているなら、会社名を外した数は要らない。
        if answer.company_applications.is_some() && !answer.rows.is_empty() {
            answer
                .relaxed
                .retain(|r| !r.condition.starts_with("会社名"));
        }
    }
    Ok(answer)
}

/// 一番長い期間の求人と応募（契約の状態を問わない）。
fn totals(a: &AppliedAnswer) -> (usize, usize) {
    a.groups
        .iter()
        .filter_map(|g| g.counts.last())
        .fold((0, 0), |(l, n), c| (l + c.listings, n + c.applications))
}
/// 0 件か極端に少ないとき、条件を 1 つずつ外して数え直す。読み違いに、聞いた人が気づけるようにする。
fn relaxed(
    answer: &AppliedAnswer,
    query: &AppliedQuery,
    owner: Option<&owner_todo::Owner>,
    count: impl Fn(&AppliedQuery, Option<&owner_todo::Owner>) -> AppliedAnswer,
) -> Vec<AppliedRelaxed> {
    /// これ以下で、外すと `TIMES` 倍以上になるなら知らせる（仮）。
    const FEW: usize = 5;
    const TIMES: usize = 10;
    let (now, _) = totals(answer);
    if now > FEW || !answer.owner_choices.is_empty() {
        return vec![];
    }
    used(query, owner)
        .into_iter()
        .filter_map(|(condition, without, owner)| {
            let (listings, applications) = totals(&count(&without, owner));
            (listings >= now * TIMES).then_some(AppliedRelaxed {
                condition,
                listings,
                applications,
            })
        })
        .collect()
}
/// 使った条件と、それだけを外した条件。
fn used<'a>(
    q: &AppliedQuery,
    owner: Option<&'a owner_todo::Owner>,
) -> Vec<(String, AppliedQuery, Option<&'a owner_todo::Owner>)> {
    let without = |f: fn(&mut AppliedQuery)| {
        let mut q = q.clone();
        f(&mut q);
        q
    };
    let mut out = vec![];
    if let Some(v) = &q.occupation {
        out.push((
            format!("職種「{v}」"),
            without(|q| q.occupation = None),
            owner,
        ));
    }
    if let Some(v) = &q.company {
        out.push((
            format!("会社名「{v}」"),
            without(|q| q.company = None),
            owner,
        ));
    }
    if let Some(o) = owner {
        out.push((format!("担当「{}」", o.name), q.clone(), None));
    }
    if !q.prefecture.is_empty() {
        let name = format!("勤務地「{}」", q.prefecture.join("・"));
        out.push((name, without(|q| q.prefecture.clear()), owner));
    }
    if !q.media.is_empty() {
        let names: Vec<_> = q.media.iter().map(|m| media_label(m)).collect();
        let name = format!("媒体「{}」", names.join("・"));
        out.push((name, without(|q| q.media.clear()), owner));
    }
    if !q.contract.is_empty() {
        let names: Vec<_> = q.contract.iter().map(|c| contract_label(*c)).collect();
        let name = format!("契約「{}」", names.join("・"));
        out.push((name, without(|q| q.contract.clear()), owner));
    }
    if let Some(v) = &q.publication {
        let name = format!("求人の状態「{v}」");
        out.push((name, without(|q| q.publication = None), owner));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn count(
    base: &Base,
    owners: &[owner_todo::Owner],
    owner: Option<&owner_todo::Owner>,
    query: &AppliedQuery,
    windows: &[(String, NaiveDate, NaiveDate)],
    apps: &[Arc<Vec<App>>],
    read_at: String,
    today: NaiveDate,
) -> AppliedAnswer {
    let n = windows.len();
    let mut tally: HashMap<&str, Tally> = HashMap::new();
    let mut no_listing = 0;
    for app in apps.iter().flat_map(|part| part.iter()) {
        let inside: Vec<bool> = windows
            .iter()
            .map(|(_, from, to)| app.day >= *from && app.day <= *to)
            .collect();
        if !inside.contains(&true) {
            continue;
        }
        no_listing += usize::from(app.listings.is_empty());
        for id in &app.listings {
            let t = tally.entry(id.as_str()).or_insert_with(|| Tally {
                counts: vec![0; n],
                received: vec![0; n],
                needed: vec![0; n],
                unhandled: vec![0; n],
                last: None,
            });
            for (i, _) in inside.iter().enumerate().filter(|(_, v)| **v) {
                t.counts[i] += 1;
                t.received[i] += usize::from(app.received);
                t.needed[i] += usize::from(app.received && app.needed);
                t.unhandled[i] += usize::from(app.unhandled);
            }
            t.last = t.last.max(Some(app.day));
        }
    }
    let names: HashMap<&str, &str> = owners
        .iter()
        .map(|o| (o.id.as_str(), o.name.as_str()))
        .collect();
    let mut rows = vec![];
    let mut groups: Vec<(AppliedGroup, Vec<BTreeSet<String>>)> = [
        ContractState::Active,
        ContractState::Expired,
        ContractState::Ended,
        ContractState::Unlinked,
    ]
    .into_iter()
    .map(|contract| {
        (
            AppliedGroup {
                contract,
                counts: vec![AppliedCount::default(); n],
            },
            vec![BTreeSet::new(); n],
        )
    })
    .collect();
    let mut found = BTreeSet::new();
    let mut machine_listings = 0;
    let mut machine_words: BTreeMap<String, usize> = BTreeMap::new();
    for row in &base.index.records {
        let Some(t) = tally.get(row.id.as_str()) else {
            continue;
        };
        found.insert(row.id.as_str());
        let contract = base.contract(row);
        let expires = contract
            .and_then(|c| c.deal.assignment.contract_expiration_date.as_deref())
            .and_then(owner_todo::date);
        let state = match contract {
            None => ContractState::Unlinked,
            Some(c) if !c.active => ContractState::Ended,
            // 満了日が空の取引は、過ぎたとは言えないので契約中に入れる。
            Some(_) if expires.is_some_and(|d| d < today) => ContractState::Expired,
            Some(_) => ContractState::Active,
        };
        let deal = contract.map(|c| c.deal);
        let consultant = deal.and_then(|d| d.assignment.consultant.as_deref());
        if (!query.contract.is_empty() && !query.contract.contains(&state))
            || (!query.media.is_empty() && !query.media.iter().any(|m| m == row.media))
            || (!query.prefecture.is_empty()
                && !row
                    .prefecture
                    .as_ref()
                    .is_some_and(|p| query.prefecture.contains(p)))
            || query
                .publication
                .as_deref()
                .is_some_and(|p| row.publication_status.as_deref() != Some(p))
            || owner.is_some_and(|o| consultant != Some(o.id.as_str()))
            || query
                .company
                .as_deref()
                .is_some_and(|w| !deal.is_some_and(|d| base.company_matches(d, w)))
        {
            continue;
        }
        if let Some(word) = &query.occupation {
            if !occupation::matches(row, word) {
                if occupation::is_left_out(row, word) {
                    machine_listings += 1;
                    for w in occupation::machine_words(row) {
                        *machine_words.entry(w).or_default() += 1;
                    }
                }
                continue;
            }
        }
        let company = deal.map_or_else(|| "（契約に結び付いていない）".into(), |d| base.company(d));
        let company_key = deal.map(|d| {
            base.company_id(d)
                .map_or_else(|| format!("取引{}", d.id), str::to_owned)
        });
        let (group, companies) = groups
            .iter_mut()
            .find(|(g, _)| g.contract == state)
            .expect("すべての契約の状態を並べてある");
        for (i, c) in group.counts.iter_mut().enumerate() {
            if t.counts[i] == 0 {
                continue;
            }
            c.listings += 1;
            c.applications += t.counts[i];
            c.received += t.received[i];
            c.received_needed += t.needed[i];
            c.unhandled += t.unhandled[i];
            if let Some(key) = &company_key {
                companies[i].insert(key.clone());
            }
        }
        rows.push(AppliedRow {
            id: row.id.clone(),
            url: listing_url(&row.id),
            contract: state,
            company,
            occupation: occupation::label(row).map(str::to_owned),
            title: row.title.clone(),
            place: row.summary.location.clone(),
            media: media_label(row.media).into(),
            publication: row.publication_status.clone(),
            counts: t.counts.clone(),
            last: t.last.map(|d| d.to_string()).unwrap_or_default(),
            owner: consultant
                .and_then(|id| names.get(id))
                .map(|n| (*n).to_owned()),
            received: t.received[n - 1],
            unhandled: t.unhandled[n - 1],
            expires: expires.map(|d| d.to_string()),
            deal_name: deal.and_then(|d| d.name.clone()),
            deal_url: deal.map(|d| deal_url(&d.id)),
        });
    }
    let order = |c: ContractState| groups.iter().position(|(g, _)| g.contract == c);
    rows.sort_by(|a, b| {
        (order(a.contract), &b.counts, &b.last, &a.id).cmp(&(
            order(b.contract),
            &a.counts,
            &a.last,
            &b.id,
        ))
    });
    let groups: Vec<AppliedGroup> = groups
        .into_iter()
        .map(|(mut g, companies)| {
            for (c, names) in g.counts.iter_mut().zip(companies) {
                c.companies = names.len();
            }
            g
        })
        .filter(|g| query.contract.is_empty() || query.contract.contains(&g.contract))
        .collect();

    let mut machine_words: Vec<(String, usize)> = machine_words.into_iter().collect();
    machine_words.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let company_missing = query
        .company
        .as_deref()
        .filter(|v| !base.index.deals.iter().any(|d| base.company_matches(d, v)))
        .map(|v| missing_reason(base, query, v));

    let mut conditions = vec![];
    if let Some(o) = owner {
        conditions.push(format!("担当コンサル: {}", o.name));
    }
    if let Some(v) = &query.company {
        let companies: BTreeSet<&str> = rows.iter().map(|r| r.company.as_str()).collect();
        conditions.push(match (companies.len(), &company_missing) {
            (_, Some(why)) => format!("会社名か取引名に「{v}」を含む（{why}）"),
            (0, None) => format!("会社名か取引名に「{v}」を含む"),
            _ => format!(
                "会社名か取引名に「{v}」を含む（{}{}）",
                companies
                    .iter()
                    .take(5)
                    .copied()
                    .collect::<Vec<_>>()
                    .join("、"),
                if companies.len() > 5 { " など" } else { "" }
            ),
        });
    }
    if let Some(v) = &query.occupation {
        conditions.push(occupation::condition(v));
    }
    if !query.media.is_empty() {
        let names: Vec<_> = query.media.iter().map(|m| media_label(m)).collect();
        conditions.push(format!("媒体: {}", names.join("・")));
    }
    if !query.prefecture.is_empty() {
        conditions.push(format!("勤務地: {}", query.prefecture.join("・")));
    }
    if !query.contract.is_empty() {
        let names: Vec<_> = query.contract.iter().map(|c| contract_label(*c)).collect();
        conditions.push(format!("契約: {}", names.join("・")));
    }
    if let Some(v) = &query.publication {
        conditions.push(format!("求人の状態: {v}"));
    }

    let mut notes = vec![
        "応募日が空の応募は、HubSpot に記録ができた日で数えています。".to_owned(),
        "同じ人の 2 回目以降の応募も数えています（氏名や電話を読まないため）。案件管理の画面より少し多く出ることがあります。".into(),
        "「受付のまま」は、段階が「応募受付」から動いていない数です。対応したあとに段階を動かしていない応募も入ります。".into(),
        "アイデム・ブルルの求人は HubSpot に無いため、入っていません。".into(),
    ];
    let day = |(y, m, d): (i32, u32, u32)| NaiveDate::from_ymd_opt(y, m, d).unwrap_or(today);
    let warning = windows
        .iter()
        .any(|(_, from, to)| *from <= day(HRH_GAP.1) && *to >= day(HRH_GAP.0))
        .then(|| {
            "2026年2〜3月は、HRハッカーの応募の記録が HubSpot にありません。この期間の数は実際より少なく出ています。".to_owned()
        });
    if no_listing > 0 {
        notes.push(format!(
            "求人に結び付いていない応募が期間内に {no_listing}件あり、入っていません。"
        ));
    }
    let missing = tally.keys().filter(|id| !found.contains(*id)).count();
    if missing > 0 {
        notes.push(format!(
            "応募はあるが、求人の一覧（{} 時点）にまだ無い求人が {missing}件あり、入っていません。",
            jst_minute(&base.index.built_at)
        ));
    }
    AppliedAnswer {
        windows: windows
            .iter()
            .map(|(label, from, to)| AppliedWindow {
                label: label.clone(),
                from: from.to_string(),
                to: to.to_string(),
            })
            .collect(),
        groups,
        rows,
        owner_choices: vec![],
        conditions,
        warning,
        notes,
        unused: vec![],
        relaxed: vec![],
        company_applications: None,
        machine_listings,
        machine_words: machine_words.into_iter().take(5).map(|(w, _)| w).collect(),
        company_missing,
        applications_at: read_at,
        listings_at: base.index.built_at.clone(),
    }
}
/// 「12/24 16:05」（日本時間）。
pub(super) fn jst_minute(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .zip(chrono::FixedOffset::east_opt(9 * 3600))
        .map(|(t, jst)| t.with_timezone(&jst).format("%-m/%-d %H:%M").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "applied_tests.rs"]
mod tests;
