//! 応募理由 × 地域 × 職種の横断集計。応募者の情報は保存せず、プロセス内に6時間だけ持つ。
//!
//! 理由はヒアリングで選ぶ選択式の項目（応募動機・勤務条件の優先順位①〜③）。文章は詳細として添えるだけで、
//! キーワードで分類しない。選択式の値がある応募だけを Search で読み、全応募の件数は Search の total で数える。
use super::*;
use chrono::{DateTime, Datelike, Months, NaiveDate, Utc};
use std::time::Instant;

const TTL: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60);
const MAX_SEARCH_PAGES: usize = 50;
const MONTHS: [u32; 3] = [1, 3, 6];
/// 応募動機（複数選択）。
const MOTIVE: &str = "oubodouki_1";
/// 勤務条件の優先順位①②③（それぞれ1つ選ぶ）。
const PRIORITIES: [&str; 3] = [
    "kinmujoukennoyuusenjuni_1",
    "kinmujoukennoyuusenjuni_2",
    "kinmujoukennoyuusenjuni_3",
];
pub(super) const SELECT_PROPERTIES: [&str; 4] =
    [MOTIVE, PRIORITIES[0], PRIORITIES[1], PRIORITIES[2]];
const TEXT_PROPERTIES: [&str; 3] = [
    "oubodouki",
    "kinmujoukennoyuusenjuni",
    "honnin_kibou_kinyuuran",
];
/// 電話ヒアリングだけ記録がある応募も読むための目印（一次対応の就業状況。ヒアリングの項目で最も多く入る）。
const HEARING_MARKER: &str = "ichijitaiou_shuugyou_joukyou";
/// 上の目印・応募理由のどれも無いのに電話ヒアリングの答えがある応募を拾う、2 回目の Search の目印。
/// 1 回目の Search の filterGroups は HubSpot の上限 (5) に達しているので、別の Search にする。
const EXTRA_HEARING_MARKERS: [&str; 4] = [
    "hoyuushikakusentaku",
    "keikenshasuu",
    "gyoumukeiken",
    "shuugyoujoukyou",
];
fn app_properties() -> Vec<&'static str> {
    let mut properties = APP_PROPERTIES.to_vec();
    // 同じ人の見分けにだけ使う（応答・ログには出さない）。
    let identity = super::deal_summary::IDENTITY_PROPERTIES.into_iter();
    for p in super::phone_hearing::hearing_properties().chain(identity) {
        if !properties.contains(&p) {
            properties.push(p);
        }
    }
    properties
}
const APP_PROPERTIES: [&str; 12] = [
    "yingmuri",
    "hs_createdate",
    "todoufuken",
    "shikuchouson",
    "oubosaki_shokushu",
    MOTIVE,
    PRIORITIES[0],
    PRIORITIES[1],
    PRIORITIES[2],
    "oubodouki",
    "kinmujoukennoyuusenjuni",
    "honnin_kibou_kinyuuran",
];
const OCCUPATION_GROUPS: [&str; 11] = [
    "営業",
    "エンジニア",
    "事務",
    "技能職",
    "サービス",
    "介護",
    "医療",
    "販売",
    "物流",
    "製造",
    "その他",
];

#[derive(Default)]
pub(super) struct Cache {
    state: tokio::sync::Mutex<CacheState>,
}
#[derive(Default)]
struct CacheState {
    snapshot: Option<(NaiveDate, Instant, Arc<Report>)>,
    built_at: Option<DateTime<Utc>>,
    refreshing: bool,
    failed_at: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Area {
    prefecture: Option<String>,
    municipality: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Selection {
    source_property: String,
    label: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Text {
    source_property: String,
    text: String,
}
#[derive(Debug, Clone, Serialize)]
struct Row {
    date: String,
    applicant_area: Area,
    job_area: Option<Area>,
    occupation: Option<String>,
    occupation_status: &'static str,
    selections: Vec<Selection>,
    texts: Vec<Text>,
    /// 電話ヒアリングの選択式・社数の答え（図に使う）。
    hearing: Vec<super::phone_hearing::HearingChoice>,
    /// 担当で絞るときに使う。画面には返さない。
    #[serde(skip)]
    listing_ids: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
struct Period {
    months: u32,
    since: String,
    /// 全応募の件数。担当で絞ったときは数えられないので出さない。
    total: Option<usize>,
    with_reason: usize,
}
#[derive(Debug, Clone, Serialize)]
struct Report {
    today: String,
    /// 選択肢の名前（HubSpot の並び順）。応募動機と優先順位は同じ選択肢を使う。
    options: Vec<String>,
    periods: Vec<Period>,
    occupation_groups: Vec<&'static str>,
    /// 電話ヒアリングの項目の並び（図の順）。
    hearing_fields: Vec<String>,
    /// 電話ヒアリングの選択肢を読めず、電話ヒアリングの項目を数えていない。
    hearing_unavailable: bool,
    rows: Vec<Row>,
}

// ---- 職種の対応表 ----
#[derive(Deserialize)]
struct GroupTable {
    #[serde(rename = "区分")]
    groups: Vec<GroupDef>,
}
#[derive(Deserialize)]
struct GroupDef {
    #[serde(rename = "名前")]
    name: String,
    #[serde(rename = "キーワード")]
    keywords: Vec<String>,
}
fn table() -> &'static [(String, Vec<String>)] {
    static TABLE: std::sync::OnceLock<Vec<(String, Vec<String>)>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let parsed: GroupTable = serde_json::from_str(include_str!("occupation_groups.json"))
            .expect("occupation_groups.json is valid");
        parsed
            .groups
            .into_iter()
            .map(|g| {
                (
                    g.name,
                    g.keywords.iter().map(|k| k.to_lowercase()).collect(),
                )
            })
            .collect()
    })
}
/// 職種の文字から区分。当たらなければ None。
pub(super) fn classify(text: &str) -> Option<&'static str> {
    let lower = text.trim().to_lowercase();
    let lower = lower.strip_prefix("その他").unwrap_or(&lower);
    table()
        .iter()
        .find(|(_, words)| words.iter().any(|w| lower.contains(w.as_str())))
        .and_then(|(name, _)| OCCUPATION_GROUPS.iter().copied().find(|g| g == name))
}

// ---- 地域 ----
fn area(prefecture: Option<&str>, municipality: Option<&str>) -> Area {
    let rounded = applicant_area::round_area(prefecture, municipality);
    let municipality = rounded.municipality.map(|m| {
        // 政令指定都市の区は市にまとめる（東京23区はそのまま）。
        match (m.find('市'), m.ends_with('区')) {
            (Some(at), true) => m[..at + '市'.len_utf8()].to_owned(),
            _ => m,
        }
    });
    Area {
        prefecture: rounded.prefecture,
        municipality,
    }
}

// ---- 応募 ----
struct App {
    id: String,
    date: NaiveDate,
    area: Area,
    occupation_text: Option<String>,
    selections: Vec<(String, String)>,
    texts: Vec<Text>,
    hearing: Vec<super::phone_hearing::HearingChoice>,
    listing_ids: BTreeSet<String>,
    /// 同じ人の見分けにだけ使う（電話・メール・氏名・生年月日と応募日）。応答には出さない。
    identity: Record,
}
impl App {
    /// 応募動機・優先順位のどれかを選んだ応募（表と「理由を聞けた応募」の数はこれで数える）。
    fn has_reason(&self) -> bool {
        !self.selections.is_empty()
    }
    /// 応募動機・優先順位か、電話ヒアリングの選択式のどれかに答えのある応募。
    fn has_anything(&self) -> bool {
        self.has_reason() || !self.hearing.is_empty()
    }
}
fn nonblank(properties: &Value, key: &str) -> Option<String> {
    properties[key]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}
fn app_date(properties: &Value) -> Option<NaiveDate> {
    let yingmuri = nonblank(properties, "yingmuri");
    let created = nonblank(properties, super::deal_summary::CREATED);
    let (day, _) =
        super::deal_summary::application_day_of(yingmuri.as_deref(), created.as_deref())?;
    NaiveDate::parse_from_str(&day, "%Y-%m-%d").ok()
}
pub(super) fn is_unset(value: &str, label: Option<&str>) -> bool {
    let plain = |s: &str| s.trim().to_lowercase();
    plain(value) == "unset"
        || plain(value) == "未設定"
        || label.is_some_and(|l| plain(l) == "未設定")
}
fn parse_app(
    row: &Value,
    labels: Option<&applicant_reasons::OptionLabels>,
    hearing_ready: bool,
) -> Option<App> {
    let id = row["id"].as_str()?.to_owned();
    let p = &row["properties"];
    let date = app_date(p)?;
    let mut selections = Vec::new();
    for property in SELECT_PROPERTIES {
        let Some(raw) = nonblank(p, property) else {
            continue;
        };
        let mut chosen: Vec<&str> = raw
            .split(';')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .collect();
        chosen.sort();
        chosen.dedup();
        for value in chosen {
            let label = labels
                .and_then(|l| l.get(property))
                .and_then(|o| o.get(value))
                .map(String::as_str);
            if is_unset(value, label) {
                continue;
            }
            let shown: String = applicant_reasons::mask_personal_details(label.unwrap_or(value))
                .chars()
                .take(applicant_reasons::MAX_VALUE_CHARS)
                .collect();
            selections.push((property.to_owned(), shown));
        }
    }
    let texts = TEXT_PROPERTIES
        .iter()
        .filter_map(|property| {
            let raw = nonblank(p, property)?;
            Some(Text {
                source_property: (*property).to_owned(),
                text: applicant_reasons::mask_personal_details(&raw)
                    .chars()
                    .take(applicant_reasons::MAX_TEXT_CHARS)
                    .collect(),
            })
        })
        .collect();
    let hearing = labels
        .filter(|_| hearing_ready)
        .map(|labels| super::phone_hearing::hearing_choices(|key| nonblank(p, key), labels))
        .unwrap_or_default();
    let identity = Record {
        id: id.clone(),
        properties: super::deal_summary::IDENTITY_PROPERTIES
            .into_iter()
            .chain(["yingmuri", super::deal_summary::CREATED])
            .map(|key| (key.to_owned(), nonblank(p, key)))
            .collect(),
    };
    Some(App {
        hearing,
        identity,
        id,
        date,
        area: area(p["todoufuken"].as_str(), p["shikuchouson"].as_str()),
        occupation_text: nonblank(p, "oubosaki_shokushu"),
        selections,
        texts,
        // Search は関連を返さない。read_links で後から入れる。
        listing_ids: BTreeSet::new(),
    })
}

// ---- 読み取り ----
#[derive(Clone)]
pub(super) struct Options {
    pub(super) labels: applicant_reasons::OptionLabels,
    /// 応募動機の選択肢の名前（displayOrder の順）。
    pub(super) order: Vec<String>,
    pub(super) definitions: BTreeMap<String, Vec<Value>>,
    /// 電話ヒアリングの選択肢の名前を読めたか。読めなければ電話ヒアリングの項目は数えない（0 件と見せない）。
    pub(super) hearing_ready: bool,
}
pub(super) fn parse_options(data: &Value) -> Option<Options> {
    let mut labels = applicant_reasons::OptionLabels::new();
    let mut order = Vec::new();
    let mut definitions = BTreeMap::new();
    for property in data["results"].as_array()? {
        let Some(name) = property["name"].as_str().filter(|name| {
            SELECT_PROPERTIES.contains(name)
                || super::phone_hearing::hearing_properties().any(|p| p == *name)
        }) else {
            continue;
        };
        let mut options: Vec<(i64, String, String)> = property["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                let value = o["value"].as_str()?.trim();
                let label = o["label"].as_str()?.trim();
                (!value.is_empty() && !label.is_empty()).then(|| {
                    (
                        o["displayOrder"].as_i64().unwrap_or(i64::MAX),
                        value.to_owned(),
                        label.to_owned(),
                    )
                })
            })
            .collect();
        options.sort_by_key(|(at, _, _)| *at);
        if !SELECT_PROPERTIES.contains(&name) {
            // 電話ヒアリングの項目は名前の対応だけ使う（選択肢の定義・並びは応募理由の分だけ返す）
            if !options.is_empty() {
                labels.insert(
                    name.to_owned(),
                    options.into_iter().map(|(_, v, l)| (v, l)).collect(),
                );
            }
            continue;
        }
        definitions.insert(
            name.to_owned(),
            options
                .iter()
                .filter(|(_, value, label)| !is_unset(value, Some(label)))
                .map(|(at, value, label)| json!({"value":value,"label":label,"display_order":at}))
                .collect(),
        );
        if name == MOTIVE {
            order = options.iter().map(|(_, _, l)| l.clone()).collect();
        }
        labels.insert(
            name.to_owned(),
            options.into_iter().map(|(_, v, l)| (v, l)).collect(),
        );
    }
    (!labels.is_empty()).then_some(Options {
        labels,
        order,
        definitions,
        hearing_ready: true,
    })
}
#[derive(Default)]
pub(super) struct OptionsCache {
    value: tokio::sync::Mutex<Option<(Instant, Option<Options>)>>,
}
pub(super) async fn read_options(service: &JobReadService) -> Option<Options> {
    let mut cached = service.selection_options.value.lock().await;
    if let Some((at, value)) = cached.as_ref() {
        let complete = value.as_ref().is_some_and(|o| o.hearing_ready);
        if at.elapsed() < if complete { TTL } else { RETRY } {
            return value.clone();
        }
    }
    let value = fetch_options(service).await;
    *cached = Some((Instant::now(), value.clone()));
    value
}
async fn fetch_options(service: &JobReadService) -> Option<Options> {
    let read = |names: Vec<&str>| {
        service.request(
            "/crm/v3/properties/0-421/batch/read",
            &[],
            Some(json!({"archived":false,"inputs":names.iter().map(|name|json!({"name":name})).collect::<Vec<_>>()})),
        )
    };
    let mut data = read(SELECT_PROPERTIES.to_vec()).await.ok()?;
    // 電話ヒアリングの選択肢の名前は別に読む。読めなくても応募理由の表は従来どおり作る（図の選択式が出ないだけ）。
    let hearing: Vec<&str> = super::phone_hearing::hearing_properties()
        .filter(|p| !SELECT_PROPERTIES.contains(p))
        .collect();
    let hearing_ready = match read(hearing).await {
        Ok(extra) => match (data["results"].as_array_mut(), extra["results"].as_array()) {
            (Some(results), Some(more)) => {
                results.extend(more.iter().cloned());
                true
            }
            _ => false,
        },
        Err(_) => false,
    };
    if !hearing_ready {
        tracing::warn!("job-copy apply reasons: hearing option labels unavailable");
    }
    parse_options(&data).map(|o| Options { hearing_ready, ..o })
}
#[derive(Default)]
struct Stats {
    searches: usize,
    link_calls: usize,
    listing_calls: usize,
}
fn search_total(data: &Value) -> Result<u64, ReadError> {
    data["total"]
        .as_u64()
        .ok_or_else(|| fail("apply_reasons_invalid_search"))
}
/// 選択式の理由か電話ヒアリングの目印が1つでも入っている応募（どれかの項目 HAS_PROPERTY の OR）。
/// 目印は 2 回の Search に分けて読み、同じ応募は 1 回だけ持つ。
async fn read_apps(
    service: &JobReadService,
    since: NaiveDate,
    today: NaiveDate,
    labels: Option<&applicant_reasons::OptionLabels>,
    hearing_ready: bool,
    stats: &mut Stats,
) -> Result<Vec<App>, ReadError> {
    // 作成日は応募日より前にならないので、作成日が起点以降なら期間の応募を取りこぼさない
    // （古い応募が後から作られた分は、下で応募日を見て外す）。
    let created_since = jst_ms(since).to_string();
    let groups_of = |markers: &[&str]| -> Vec<Value> {
        markers
            .iter()
            .map(|p| {
                json!({"filters":[{"propertyName":p,"operator":"HAS_PROPERTY"},
                    {"propertyName":"hs_createdate","operator":"GTE","value":created_since}]})
            })
            .collect()
    };
    let mut first: Vec<&str> = SELECT_PROPERTIES.to_vec();
    first.push(HEARING_MARKER);
    let mut searches = vec![groups_of(&first)];
    // 電話ヒアリングの選択肢を読めないときは数えないので、2 回目は読まない。
    if hearing_ready {
        searches.push(groups_of(&EXTRA_HEARING_MARKERS));
    }
    let mut apps = Vec::new();
    let mut ids = BTreeSet::new();
    for groups in searches {
        search_apps(
            service,
            &groups,
            since,
            today,
            labels,
            hearing_ready,
            stats,
            &mut ids,
            &mut apps,
        )
        .await?;
    }
    Ok(apps)
}
#[allow(clippy::too_many_arguments)] // read_apps の 1 回の Search を最後のページまで読むだけの手続き。
async fn search_apps(
    service: &JobReadService,
    groups: &[Value],
    since: NaiveDate,
    today: NaiveDate,
    labels: Option<&applicant_reasons::OptionLabels>,
    hearing_ready: bool,
    stats: &mut Stats,
    ids: &mut BTreeSet<String>,
    apps: &mut Vec<App>,
) -> Result<(), ReadError> {
    let mut after: Option<Value> = None;
    for _ in 0..MAX_SEARCH_PAGES {
        let mut body = json!({"filterGroups":groups,"properties":app_properties(),"limit":200,
            "sorts":[{"propertyName":"hs_object_id","direction":"ASCENDING"}]});
        if let Some(cursor) = &after {
            body["after"] = cursor.clone();
        }
        let data = service
            .request("/crm/v3/objects/0-421/search", &[], Some(body))
            .await?;
        stats.searches += 1;
        if search_total(&data)? > 10_000 {
            return Err(fail("apply_reasons_search_limit"));
        }
        for row in data["results"]
            .as_array()
            .ok_or_else(|| fail("apply_reasons_invalid_search"))?
        {
            let Some(app) = parse_app(row, labels, hearing_ready) else {
                continue;
            };
            if app.date > today || app.date < since || !app.has_anything() {
                continue;
            }
            if ids.insert(app.id.clone()) {
                apps.push(app);
            }
        }
        match data.pointer("/paging/next/after").cloned() {
            None => return Ok(()),
            Some(next) if after.as_ref() != Some(&next) => after = Some(next),
            _ => return Err(fail("apply_reasons_invalid_paging")),
        }
    }
    Err(fail("apply_reasons_too_many_pages"))
}
fn day_ms(d: NaiveDate) -> i64 {
    d.and_hms_opt(0, 0, 0)
        .expect("midnight")
        .and_utc()
        .timestamp_millis()
}
/// JST のその日の 0 時 = 前日 15 時 (UTC)。
fn jst_ms(d: NaiveDate) -> i64 {
    day_ms(d) - 9 * 60 * 60 * 1000
}
/// 応募日 (yingmuri、無ければ作成日の JST の日付) が since 以降 today 以前の応募を数える Search。
fn count_body(since: NaiveDate, today: NaiveDate) -> Value {
    let end = today + chrono::Duration::days(1);
    json!({"filterGroups":[
        {"filters":[
            {"propertyName":"yingmuri","operator":"GTE","value":day_ms(since).to_string()},
            {"propertyName":"yingmuri","operator":"LT","value":day_ms(end).to_string()}]},
        {"filters":[
            {"propertyName":"yingmuri","operator":"NOT_HAS_PROPERTY"},
            {"propertyName":"hs_createdate","operator":"GTE","value":jst_ms(since).to_string()},
            {"propertyName":"hs_createdate","operator":"LT","value":jst_ms(end).to_string()}]}
    ],"properties":["hs_object_id"],"limit":1})
}
async fn count_apps(
    service: &JobReadService,
    since: NaiveDate,
    today: NaiveDate,
    stats: &mut Stats,
) -> Result<usize, ReadError> {
    let data = service
        .request(
            "/crm/v3/objects/0-421/search",
            &[],
            Some(count_body(since, today)),
        )
        .await?;
    stats.searches += 1;
    Ok(search_total(&data)? as usize)
}
fn no_association_ids(error: &Value) -> Option<Vec<String>> {
    if error["subCategory"].as_str() != Some("crm.associations.NO_ASSOCIATIONS_FOUND") {
        return None;
    }
    error
        .pointer("/context/fromObjectId")?
        .as_array()?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .collect()
}
/// 応募 → 求人票。関連の無い応募は空。欠けた応答は失敗にする（関連なしと見なさない）。
async fn read_links(
    service: &JobReadService,
    ids: &[String],
    stats: &mut Stats,
) -> Result<BTreeMap<String, BTreeSet<String>>, ReadError> {
    let mut links = BTreeMap::<String, BTreeSet<String>>::new();
    for chunk in ids.chunks(100) {
        let data = service
            .request(
                "/crm/v4/associations/0-421/0-420/batch/read",
                &[],
                Some(json!({"inputs":chunk.iter().map(|id|json!({"id":id})).collect::<Vec<_>>()})),
            )
            .await?;
        stats.link_calls += 1;
        let expected: BTreeSet<&str> = chunk.iter().map(String::as_str).collect();
        let mut seen = BTreeSet::new();
        for error in data["errors"].as_array().into_iter().flatten() {
            for id in no_association_ids(error).ok_or_else(|| fail("hubspot_partial_read"))? {
                if !expected.contains(id.as_str()) || !seen.insert(id.clone()) {
                    return Err(fail("hubspot_invalid_response"));
                }
                links.entry(id).or_default();
            }
        }
        for row in data["results"]
            .as_array()
            .ok_or_else(|| fail("hubspot_invalid_response"))?
        {
            let id = row
                .pointer("/from/id")
                .and_then(Value::as_str)
                .ok_or_else(|| fail("hubspot_invalid_response"))?;
            if !expected.contains(id) || !seen.insert(id.to_owned()) || row.get("paging").is_some()
            {
                return Err(fail("hubspot_partial_read"));
            }
            let entry = links.entry(id.to_owned()).or_default();
            for target in row["to"]
                .as_array()
                .ok_or_else(|| fail("hubspot_invalid_response"))?
            {
                let target = target["toObjectId"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| target["toObjectId"].as_u64().map(|n| n.to_string()))
                    .ok_or_else(|| fail("hubspot_invalid_response"))?;
                entry.insert(target);
            }
        }
        if seen.len() != expected.len() {
            return Err(fail("hubspot_partial_read"));
        }
    }
    Ok(links)
}
/// 存在しない・読めない求人票は飛ばす（1件のために全体を失敗にしない）。
async fn read_listings(
    service: &JobReadService,
    ids: &[String],
    stats: &mut Stats,
) -> Result<BTreeMap<String, Record>, ReadError> {
    let mut found = BTreeMap::new();
    for chunk in ids.chunks(100) {
        let data = service
            .request(
                "/crm/v3/objects/0-420/batch/read",
                &[],
                Some(
                    json!({"properties":["todoufuken","shikuchouson","zhizhong"],
                    "inputs":chunk.iter().map(|id|json!({"id":id})).collect::<Vec<_>>()}),
                ),
            )
            .await?;
        stats.listing_calls += 1;
        let rows: Vec<Record> = serde::Deserialize::deserialize(&data["results"])
            .map_err(|_| fail("hubspot_invalid_response"))?;
        found.extend(rows.into_iter().map(|r| (r.id.clone(), r)));
    }
    Ok(found)
}

// ---- 組み立て ----
fn build_row(app: &App, listings: &BTreeMap<String, Record>) -> Row {
    let related: Vec<&Record> = app
        .listing_ids
        .iter()
        .filter_map(|id| listings.get(id))
        .collect();
    let areas: BTreeSet<_> = related
        .iter()
        .map(|r| {
            let a = area(r.value("todoufuken"), r.value("shikuchouson"));
            (a.prefecture, a.municipality)
        })
        .collect();
    let job_area = match areas.len() {
        1 => areas
            .into_iter()
            .next()
            .map(|(prefecture, municipality)| Area {
                prefecture,
                municipality,
            }),
        _ => None,
    };
    // 職種は求人票ごと（求人票に無ければ応募の職種）。食い違えば不明。
    let outcomes: BTreeSet<Option<Option<&'static str>>> = if related.is_empty() {
        BTreeSet::from([app.occupation_text.as_deref().map(classify)])
    } else {
        related
            .iter()
            .map(|r| {
                r.value("zhizhong")
                    .or(app.occupation_text.as_deref())
                    .map(classify)
            })
            .collect()
    };
    let (occupation, status) = if outcomes.len() > 1 {
        (None, "conflict")
    } else {
        match outcomes.into_iter().next().flatten() {
            None => (None, "missing"),
            Some(None) => (None, "unmatched"),
            Some(Some(group)) => (Some(group.to_owned()), "grouped"),
        }
    };
    Row {
        date: app.date.to_string(),
        applicant_area: app.area.clone(),
        job_area,
        occupation,
        occupation_status: status,
        selections: app
            .selections
            .iter()
            .map(|(p, l)| Selection {
                source_property: p.clone(),
                label: l.clone(),
            })
            .collect(),
        texts: app.texts.clone(),
        hearing: app.hearing.clone(),
        listing_ids: app.listing_ids.iter().cloned().collect(),
    }
}
fn since_for(today: NaiveDate, months: u32) -> NaiveDate {
    today
        .checked_sub_months(Months::new(months))
        .unwrap_or(NaiveDate::from_ymd_opt(today.year() - 1, 1, 1).unwrap())
}
fn assemble(
    today: NaiveDate,
    options: Vec<String>,
    totals: &[usize],
    apps: &[App],
    listings: &BTreeMap<String, Record>,
) -> Report {
    let mut sorted: Vec<&App> = apps.iter().collect();
    sorted.sort_by(|a, b| b.date.cmp(&a.date).then(a.id.cmp(&b.id)));
    let rows: Vec<Row> = sorted.iter().map(|a| build_row(a, listings)).collect();
    let periods = MONTHS
        .iter()
        .zip(totals)
        .map(|(&months, &total)| {
            let since = since_for(today, months);
            Period {
                months,
                since: since.to_string(),
                total: Some(total),
                with_reason: apps
                    .iter()
                    .filter(|a| a.date >= since && a.has_reason())
                    .count(),
            }
        })
        .collect();
    Report {
        today: today.to_string(),
        options,
        periods,
        occupation_groups: OCCUPATION_GROUPS.to_vec(),
        hearing_fields: super::phone_hearing::hearing_field_labels(),
        hearing_unavailable: false,
        rows,
    }
}
/// 同じ求人への同じ人の 2 件目以降は、その求人では数えない（2026-11-15 ユーザー決定。電話ヒアリングの画面と同じ判定）。
/// 求人ごとに見て、2 件目以降になった求人を関連から外す。どの求人でも 2 件目以降になった応募は行から外し、
/// その答え（応募理由・電話ヒアリング）を、残す 1 件にまだ無い項目だけ寄せる（同じ人なら 1 回だけ数える）。
fn merge_repeats(mut apps: Vec<App>) -> Vec<App> {
    let mut by_listing = BTreeMap::<&str, Vec<usize>>::new();
    for (i, app) in apps.iter().enumerate() {
        for listing in &app.listing_ids {
            by_listing.entry(listing.as_str()).or_default().push(i);
        }
    }
    // (2 件目以降の応募, 求人, 残す応募)
    let mut repeats: Vec<(usize, String, usize)> = vec![];
    for (listing, members) in by_listing {
        if members.len() < 2 {
            continue;
        }
        let records: Vec<Record> = members.iter().map(|&i| apps[i].identity.clone()).collect();
        let index: BTreeMap<&str, usize> =
            members.iter().map(|&i| (apps[i].id.as_str(), i)).collect();
        for (id, kept) in super::deal_summary::applicant_groups(&records) {
            if id != kept {
                repeats.push((index[id.as_str()], listing.to_owned(), index[kept.as_str()]));
            }
        }
    }
    if repeats.is_empty() {
        return apps;
    }
    let mut target = BTreeMap::<usize, usize>::new();
    for (i, listing, kept) in repeats {
        apps[i].listing_ids.remove(&listing);
        target.entry(i).or_insert(kept);
    }
    let mut dropped: Vec<usize> = target
        .keys()
        .copied()
        .filter(|&i| apps[i].listing_ids.is_empty())
        .collect();
    // 応募日の早い 2 件目から寄せる（残す 1 件に無い項目だけ埋める）。
    dropped.sort_by(|&a, &b| {
        apps[a]
            .date
            .cmp(&apps[b].date)
            .then(apps[a].id.cmp(&apps[b].id))
    });
    for &i in &dropped {
        let to = target[&i];
        let (selections, texts, hearing) = (
            apps[i].selections.clone(),
            apps[i].texts.clone(),
            apps[i].hearing.clone(),
        );
        let kept = &mut apps[to];
        let have: BTreeSet<String> = kept.selections.iter().map(|(p, _)| p.clone()).collect();
        kept.selections
            .extend(selections.into_iter().filter(|(p, _)| !have.contains(p)));
        let have: BTreeSet<String> = kept
            .texts
            .iter()
            .map(|t| t.source_property.clone())
            .collect();
        kept.texts.extend(
            texts
                .into_iter()
                .filter(|t| !have.contains(&t.source_property)),
        );
        let have: BTreeSet<String> = kept.hearing.iter().map(|h| h.field.clone()).collect();
        kept.hearing
            .extend(hearing.into_iter().filter(|h| !have.contains(&h.field)));
    }
    let dropped: BTreeSet<usize> = dropped.into_iter().collect();
    apps.into_iter()
        .enumerate()
        .filter(|(i, _)| !dropped.contains(i))
        .map(|(_, app)| app)
        .collect()
}
async fn fetch(service: &JobReadService, today: NaiveDate) -> Result<Report, ReadError> {
    // メモリ計測: 応募理由の集計の作り直し 1 回
    let _task = crate::mem_watch::task("job_copy.apply_reasons");
    let since = since_for(today, *MONTHS.last().unwrap());
    let mut stats = Stats::default();
    let options = read_options(service).await;
    let hearing_ready = options.as_ref().is_some_and(|o| o.hearing_ready);
    let mut apps = read_apps(
        service,
        since,
        today,
        options.as_ref().map(|o| &o.labels),
        hearing_ready,
        &mut stats,
    )
    .await?;
    let mut totals = Vec::new();
    for months in MONTHS {
        totals.push(count_apps(service, since_for(today, months), today, &mut stats).await?);
    }
    let app_ids: Vec<String> = apps.iter().map(|a| a.id.clone()).collect();
    let mut links = read_links(service, &app_ids, &mut stats).await?;
    for app in &mut apps {
        app.listing_ids = links.remove(&app.id).unwrap_or_default();
    }
    let apps = merge_repeats(apps);
    let ids: Vec<String> = apps
        .iter()
        .flat_map(|a| a.listing_ids.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let listings = read_listings(service, &ids, &mut stats).await?;
    tracing::info!(
        searches = stats.searches,
        link_calls = stats.link_calls,
        listing_calls = stats.listing_calls,
        apps = apps.len(),
        "job-copy apply reasons reads"
    );
    let order = options.map(|o| o.order).unwrap_or_default();
    let mut report = assemble(today, order, &totals, &apps, &listings);
    report.hearing_unavailable = !hearing_ready;
    Ok(report)
}

// ---- API ----
/// 案件・顧客の画面から、その求人に届いた応募だけを数えるときに渡す（カンマ区切り、500 件まで）。
#[derive(Deserialize)]
pub(super) struct ListingsQuery {
    listings: Option<String>,
}
fn listing_filter(raw: &str) -> Result<BTreeSet<String>, ReadError> {
    let ids: BTreeSet<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect();
    if ids.is_empty()
        || ids.len() > 500
        || ids
            .iter()
            .any(|id| id.len() > 20 || !id.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(ReadError(StatusCode::BAD_REQUEST, "invalid_listing_ids"));
    }
    Ok(ids)
}
pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(owner): Query<owner_todo::OwnerQuery>,
    Query(listing_query): Query<ListingsQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    let service = listings::service(&access)?;
    let today = (Utc::now() + chrono::Duration::hours(9)).date_naive();
    if let Some(raw) = listing_query.listings.as_deref() {
        let ids = listing_filter(raw)?;
        let data = answer(service, today, Some((ids, None))).await;
        return Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(data)));
    }
    let scope = match listings::owner_listing_scope(service, &owner, &email).await? {
        listings::ListingScope::Ready(scope) => scope,
        listings::ListingScope::Preparing => {
            // 担当の情報が準備中でも、全社の集計の作成は先に始めておく。
            answer(service, today, None).await;
            return Ok((
                [(header::CACHE_CONTROL, "private, no-store")],
                Json(json!({"status":"preparing"})),
            ));
        }
    };
    let data = answer(service, today, scope).await;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(data)))
}

/// 選んだ担当の求人票に結び付く応募だけに絞る。全応募の件数は絞れないので出さない。
fn scoped(report: &Report, listing_ids: &BTreeSet<String>) -> Report {
    let rows: Vec<Row> = report
        .rows
        .iter()
        .filter(|r| r.listing_ids.iter().any(|id| listing_ids.contains(id)))
        .cloned()
        .collect();
    let periods = report
        .periods
        .iter()
        .map(|p| Period {
            months: p.months,
            since: p.since.clone(),
            total: None,
            with_reason: rows
                .iter()
                .filter(|r| r.date >= p.since && !r.selections.is_empty())
                .count(),
        })
        .collect();
    Report {
        today: report.today.clone(),
        options: report.options.clone(),
        periods,
        occupation_groups: report.occupation_groups.clone(),
        hearing_fields: report.hearing_fields.clone(),
        hearing_unavailable: report.hearing_unavailable,
        rows,
    }
}

async fn answer(
    service: &JobReadService,
    today: NaiveDate,
    scope: Option<(BTreeSet<String>, Option<String>)>,
) -> Value {
    let mut cache = service.apply_reasons.state.lock().await;
    // 電話ヒアリングの選択肢を読めなかった集計は長く覚えず、1 分で作り直す。
    let fresh = cache.snapshot.as_ref().is_some_and(|(day, at, report)| {
        *day == today
            && at.elapsed()
                < if report.hearing_unavailable {
                    RETRY
                } else {
                    TTL
                }
    });
    if !fresh && !cache.refreshing && !cache.failed_at.is_some_and(|at| at.elapsed() < RETRY) {
        cache.refreshing = true;
        let mut service = service.clone();
        service.hs = service.hs.background();
        tokio::spawn(async move {
            let result = fetch(&service, today).await;
            let mut cache = service.apply_reasons.state.lock().await;
            match result {
                Ok(report) => {
                    cache.snapshot = Some((today, Instant::now(), Arc::new(report)));
                    cache.built_at = Some(Utc::now());
                    cache.failed_at = None;
                }
                Err(_) => {
                    cache.failed_at = Some(Instant::now());
                    tracing::warn!("job-copy apply reasons refresh failed");
                }
            }
            cache.refreshing = false;
        });
    }
    if let Some((_, _, report)) = &cache.snapshot {
        let (report, scope_name) = match &scope {
            Some((ids, name)) => (Arc::new(scoped(report, ids)), name.clone()),
            None => (report.clone(), None),
        };
        json!({"status":"ready", "report":report, "scope":{"scoped":scope.is_some(), "owner_name":scope_name}, "refresh_failed":cache.failed_at.is_some(),
            "built_at":cache.built_at, "stale":!fresh, "refreshing":cache.refreshing})
    } else {
        json!({"status":if cache.failed_at.is_some() {"failed"} else {"preparing"}})
    }
}

#[cfg(test)]
#[path = "apply_reasons_tests.rs"]
mod tests;
