//! Deal batch index reads and column-only comparison summaries.
use super::*;
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Summary {
    /// HRハッカーは本文の「Indeed表示職種名」、AirWork は項目「職種」。
    pub(super) occupation: Option<String>,
    /// 求人票の項目「職種」（募集職種名）。職種の一括指定の手がかり。媒体によらず同じ項目。
    #[serde(default)]
    pub(super) job_kind: Option<String>,
    /// 雇用形態（HRハッカーは本文、ほかは求人票の項目）。読んだが空なら空文字。
    /// None は、この項目を読む前に作った控え。
    #[serde(default)]
    pub(super) employment: Option<String>,
    pub(super) location: Option<String>,
    pub(super) salary_kind: Option<String>,
    pub(super) salary_min: Option<String>,
    pub(super) salary_max: Option<String>,
    pub(super) hours: Option<String>,
    pub(super) holidays: Option<String>,
    pub(super) body_changed_at: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Deal {
    pub(super) id: String,
    pub(super) name: Option<String>,
    /// 取引のステージ ID と作成日（YYYY-MM-DD）。ホームの顧客表だけが使う。画面には返さない。
    #[serde(skip)]
    pub(super) pipeline: Option<String>,
    #[serde(skip)]
    pub(super) stage: Option<String>,
    #[serde(skip)]
    pub(super) created_at: Option<String>,
    #[serde(skip)]
    pub(super) assignment: owner_todo::Assignment,
    #[serde(skip)]
    pub(super) profile: DealProfile,
    pub(super) count: usize,
}
/// 取引の会社の業種と人数（質問に答える道具で「近い会社」を探すのに使う）。画面には返さない。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct DealProfile {
    pub(super) industry: Option<String>,
    pub(super) employees: Option<u32>,
}
impl DealProfile {
    pub(super) const PROPERTIES: [&'static str; 2] = ["gyoukai", "kigyouzentaininzuu"];
    pub(super) fn from_record(record: &Record) -> Self {
        Self {
            industry: record.value("gyoukai").map(str::to_owned),
            employees: record
                .value("kigyouzentaininzuu")
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| *v >= 0.0)
                .map(|v| v as u32),
        }
    }
}
/// [`summary`] が読む欄 (本文 2 欄と、求人票の構造化された欄)。
/// 本文のまとめ読みはこの欄だけを頼む。`summary` で読む欄を足したらここにも足す
/// (テスト `summary_reads_only_summary_properties` で確かめる)。
pub(super) const SUMMARY_PROPERTIES: &[&str] = &[
    "hrh_kyuujinhyou_honbun",
    "shigotonaiyou",
    "zhizhong",
    "todoufuken",
    "shikuchouson",
    "qinwude",
    "kyuuyokeitai",
    "kinmujikan",
    "kyuujitsu",
    "guyongxingtai",
];
pub(super) fn summary(record: &Record, media: &str) -> Summary {
    let body = record
        .value(if media == "hrh" {
            "hrh_kyuujinhyou_honbun"
        } else {
            "shigotonaiyou"
        })
        .unwrap_or("");
    let fields = super::hrh_copy::fields(body);
    let get = |key: &str| fields.get(key).filter(|v| !v.is_empty()).cloned();
    // Free-text salary/hours are deliberately not interpreted.
    let holidays = get("休日休暇").or_else(|| {
        ["仕事情報補足", "自由項目"].into_iter().find_map(|prefix| {
            (1..=4).find_map(|n| {
                let title = fields.get(format!("{prefix}{n}のタイトル").as_str())?;
                ["休日", "休日・休暇", "休日休暇", "休暇"]
                    .contains(&title.trim())
                    .then(|| get(&format!("{prefix}{n}の内容")))
                    .flatten()
            })
        })
    });
    let air = |key| record.value(key).map(str::to_owned);
    Summary {
        occupation: if media == "hrh" {
            get("Indeed表示職種名")
        } else {
            record.value("zhizhong").map(str::to_owned)
        },
        job_kind: record.value("zhizhong").map(str::to_owned),
        employment: Some(
            get("雇用形態")
                .or_else(|| record.value("guyongxingtai").map(str::to_owned))
                .unwrap_or_default(),
        ),
        location: if media == "hrh" {
            let parts: Vec<_> = [record.value("todoufuken"), record.value("shikuchouson")]
                .into_iter()
                .flatten()
                .collect();
            (!parts.is_empty()).then(|| parts.join(""))
        } else {
            record.value("qinwude").map(str::to_owned)
        },
        salary_kind: if media == "hrh" {
            get("給与形態").map(|v| crate::job_gen::copy_display::code("給与形態", &v))
        } else {
            air("kyuuyokeitai").filter(|v| v != "unset")
        },
        salary_min: get("基本給与 最小"),
        salary_max: get("基本給与 最大"),
        hours: if media == "hrh" {
            get("勤務時間")
        } else {
            air("kinmujikan")
        },
        holidays: if media == "hrh" {
            holidays
        } else {
            air("kyuujitsu")
        },
        body_changed_at: None,
    }
}
pub(super) fn publication(record: &Record, media: &str) -> Option<String> {
    Some(
        crate::job_gen::publication::label(
            record.value("kyuujin_status"),
            match media {
                "hrh" => record.value("baitai_genjoukyou_hrhakkaa"),
                "airwork" => record.value("baitai_genjoukyou_airwork"),
                _ => None,
            },
            media,
        )
        .to_owned(),
    )
}
pub(super) fn body_changed_at(data: &Value, media: &str) -> Option<String> {
    let key = if media == "hrh" {
        "hrh_kyuujinhyou_honbun"
    } else {
        "shigotonaiyou"
    };
    let mut history: Vec<_> = data["propertiesWithHistory"][key]
        .as_array()?
        .iter()
        .map(|v| {
            Some((
                chrono::DateTime::parse_from_rfc3339(v["timestamp"].as_str()?).ok()?,
                v["value"].as_str()?,
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    history.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    if history
        .windows(2)
        .any(|w| w[0].0 == w[1].0 && w[0].1 != w[1].1)
    {
        return None;
    }
    let current = data["properties"][key].as_str()?;
    if history.first()?.1 != current {
        return None;
    }
    let end = history
        .iter()
        .take_while(|(_, value)| *value == current)
        .last()?;
    // A truncated all-equal history cannot establish when the value changed.
    if history.len() >= 20 && history.iter().all(|(_, value)| *value == current) {
        return None;
    }
    Some(end.0.to_rfc3339())
}
fn no_association_ids(error: &Value) -> Option<Vec<String>> {
    if error["subCategory"].as_str() != Some("crm.associations.NO_ASSOCIATIONS_FOUND") {
        return None;
    }
    let ids: Vec<String> = error
        .pointer("/context/fromObjectId")?
        .as_array()?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .collect::<Option<_>>()?;
    (!ids.is_empty()).then_some(ids)
}
// Strict batch paging: missing/error rows never turn into a false "no deal" or zero count.
/// Four batch reads at most; continuations stay within their original chunk.
pub(super) async fn index_associations(
    reader: &IndexReader,
    ids: &[String],
    to: &str,
) -> Result<BTreeMap<String, Vec<String>>, ReadError> {
    let mut result = BTreeMap::new();
    for group in ids.chunks(4_000) {
        let mut tasks = tokio::task::JoinSet::new();
        for chunk in group.chunks(1_000) {
            let (reader, ids, to) = (reader.clone(), chunk.to_vec(), to.to_owned());
            tasks.spawn(async move { index_associations_chunk(&reader, &ids, &to).await });
        }
        while let Some(result_chunk) = tasks.join_next().await {
            result.extend(result_chunk.map_err(|_| fail("hubspot_read_failed"))??);
        }
    }
    Ok(result)
}

async fn index_associations_chunk(
    reader: &IndexReader,
    ids: &[String],
    to: &str,
) -> Result<BTreeMap<String, Vec<String>>, ReadError> {
    let mut result = BTreeMap::new();
    for chunk in ids.chunks(1000) {
        let mut pending: Vec<_> = chunk.iter().map(|id| json!({"id":id})).collect();
        let mut targets = BTreeMap::<String, BTreeSet<String>>::new();
        let mut seen = BTreeSet::new();
        while !pending.is_empty() {
            let expected: BTreeSet<_> = pending
                .iter()
                .filter_map(|v| v["id"].as_str().map(str::to_owned))
                .collect();
            let data = reader
                .read(
                    &format!("/crm/v4/associations/0-420/{to}/batch/read"),
                    &[],
                    Some(&json!({"inputs":pending})),
                    &super::super::listing_retry::DELAYS,
                )
                .await?;
            let mut actual = BTreeSet::new();
            // HubSpot reports "no associations" as an error row per object, not as `to: []`.
            // Only that sub-category means "none"; any other error is still a failed read.
            for error in data
                .get("errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let ids = no_association_ids(error).ok_or_else(|| fail("hubspot_partial_read"))?;
                for id in ids {
                    if !expected.contains(&id) || !actual.insert(id.clone()) {
                        return Err(fail("hubspot_invalid_response"));
                    }
                    targets.entry(id).or_default();
                }
            }
            let rows = data["results"]
                .as_array()
                .ok_or_else(|| fail("hubspot_invalid_response"))?;
            pending = vec![];
            for row in rows {
                let id = row
                    .pointer("/from/id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| fail("hubspot_invalid_response"))?;
                if !expected.contains(id) || !actual.insert(id.to_owned()) {
                    return Err(fail("hubspot_invalid_response"));
                }
                let entry = targets.entry(id.into()).or_default();
                for target in row["to"]
                    .as_array()
                    .ok_or_else(|| fail("hubspot_invalid_response"))?
                {
                    let target = target["toObjectId"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| target["toObjectId"].as_u64().map(|v| v.to_string()))
                        .ok_or_else(|| fail("hubspot_invalid_response"))?;
                    valid_id(&target).map_err(|_| fail("hubspot_invalid_response"))?;
                    entry.insert(target);
                }
                if let Some(next) = row.pointer("/paging/next") {
                    let after = next["after"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| next["after"].as_u64().map(|v| v.to_string()))
                        .ok_or_else(|| fail("association_paging_invalid"))?;
                    if !seen.insert((id.to_owned(), after.clone())) {
                        return Err(fail("association_paging_invalid"));
                    }
                    pending.push(json!({"id":id,"after":after}));
                } else if row.get("paging").is_some() {
                    return Err(fail("association_paging_invalid"));
                }
            }
            if actual != expected {
                return Err(fail("hubspot_partial_read"));
            }
        }
        result.extend(
            targets
                .into_iter()
                .map(|(id, ids)| (id, ids.into_iter().collect())),
        );
    }
    Ok(result)
}
/// Deal names and home columns: batches of 100, at most four in flight.
pub(super) async fn index_deal_records(
    reader: &IndexReader,
    ids: &[String],
) -> Result<Vec<Record>, ReadError> {
    let mut records = Vec::new();
    for group in ids.chunks(400) {
        let mut tasks = tokio::task::JoinSet::new();
        for chunk in group.chunks(100) {
            let (reader, ids) = (reader.clone(), chunk.to_vec());
            tasks.spawn(async move {
                let body = json!({
                    "properties": owner_todo::DEAL_PROPERTIES
                        .iter()
                        .chain(&DealProfile::PROPERTIES)
                        .collect::<Vec<_>>(),
                    "inputs": ids.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()
                });
                let data = reader
                    .read(
                        "/crm/v3/objects/deals/batch/read",
                        &[],
                        Some(&body),
                        &super::super::listing_retry::DELAYS,
                    )
                    .await?;
                let page: Page = serde::Deserialize::deserialize(&data)
                    .map_err(|_| fail("hubspot_invalid_response"))?;
                if data
                    .get("errors")
                    .and_then(Value::as_array)
                    .is_some_and(|v| !v.is_empty())
                    || page.results.len() != ids.len()
                    || page.results.iter().map(|r| &r.id).collect::<BTreeSet<_>>()
                        != ids.iter().collect::<BTreeSet<_>>()
                {
                    return Err(fail("hubspot_partial_read"));
                }
                Ok::<_, ReadError>(page.results)
            });
        }
        while let Some(result) = tasks.join_next().await {
            records.extend(result.map_err(|_| fail("hubspot_read_failed"))??);
        }
    }
    Ok(records)
}

pub(super) fn deal_candidates(index: &Index, search: &str) -> Vec<Deal> {
    let search = normalize(search);
    let mut deals: Vec<_> = index
        .deals
        .iter()
        .filter(|d| {
            search.is_empty()
                || normalize(d.name.as_deref().unwrap_or("取引名未取得")).contains(&search)
        })
        .cloned()
        .collect();
    deals.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    deals.truncate(30);
    deals
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::handlers::job_copy_live) struct ComparisonQuery {
    ids: String,
}
pub(in crate::handlers::job_copy_live) async fn read_comparison(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<ComparisonQuery>,
) -> Result<impl IntoResponse, ReadError> {
    authorized_user(&state, &access, &session).await?;
    let ids: Vec<String> = query.ids.split(',').map(str::to_owned).collect();
    if !(2..=5).contains(&ids.len()) || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(ReadError(StatusCode::BAD_REQUEST, "listing_filter_invalid"));
    }
    for id in &ids {
        valid_id(id)?;
    }
    let service = service(&access)?;
    let records = service.batch("0-420", &ids, PROPERTIES).await?;
    let mut jobs = Vec::new();
    for id in ids {
        let record = records
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| fail("hubspot_partial_read"))?;
        let listing = listing(record).ok_or_else(|| fail("listing_media_invalid"))?;
        let body = record.value(if listing.media == "hrh" {
            "hrh_kyuujinhyou_honbun"
        } else {
            "shigotonaiyou"
        });
        jobs.push(json!({"fields":comparison_fields(record, listing.media),"listing":listing,"body":body}));
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"jobs":jobs})),
    ))
}
/// Media-independent display keys. This does not identify the same job across media.
pub(super) fn comparison_fields(record: &Record, media: &str) -> BTreeMap<String, String> {
    if media == "hrh" {
        let mut fields: BTreeMap<String, String> =
            super::hrh_copy::fields84(record.value("hrh_kyuujinhyou_honbun").unwrap_or(""))
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect();
        let conditions = summary(record, media);
        for (key, value) in [
            ("勤務地", conditions.location),
            ("休日・休暇", conditions.holidays),
        ] {
            if let Some(value) = value {
                fields.insert(key.into(), value);
            }
        }
        return fields;
    }
    [
        ("案件名", "hs_name"),
        ("仕事内容", "shigotonaiyou"),
        ("Indeed表示職種名", "zhizhong"),
        ("勤務地", "qinwude"),
        ("給与形態", "kyuuyokeitai"),
        ("勤務時間", "kinmujikan"),
        ("休日・休暇", "kyuujitsu"),
        ("雇用形態", "guyongxingtai"),
        ("福利厚生", "fukurikousei"),
    ]
    .into_iter()
    .filter_map(|(key, prop)| {
        record.value(prop).filter(|v| *v != "unset").map(|v| {
            (
                key.into(),
                if prop == "guyongxingtai" {
                    match v {
                        "full_time" => "正社員",
                        "contract" => "契約社員",
                        "outsourced" => "業務委託",
                        "part_time" => "パート・アルバイト",
                        "other" => "その他",
                        _ => "確認が必要",
                    }
                    .into()
                } else {
                    v.into()
                },
            )
        })
    })
    .collect()
}
/// History is intentionally fetched only for the requested visible rows, never the index.
pub(super) async fn body_dates(
    service: &JobReadService,
    ids: &[String],
) -> Result<Value, ReadError> {
    let mut dates = BTreeMap::new();
    let mut changes = BTreeMap::new();
    for chunk in ids.chunks(50) {
        // 同じ 1 回の読み取りで、本文・画像・公開状況の履歴も読む（案件の出来事に使う。呼び出しは増えない）。
        let data = service.request("/crm/v3/objects/0-420/batch/read", &[], Some(json!({"inputs":chunk.iter().map(|id| json!({"id":id})).collect::<Vec<_>>(), "properties":["id_hrhakkaa","id_airwork","id_reclogi","reclogi_moto_hr_kyuujin_id","kyuujin_status","hrh_kyuujinhyou_honbun","shigotonaiyou","koukai_kaishi_nichiji","baitai_genjoukyou_hrhakkaa"], "propertiesWithHistory":BODY_DATES_HISTORY}))).await?;
        let page: Page = Page::deserialize(&data).map_err(|_| fail("hubspot_invalid_response"))?;
        if data
            .get("errors")
            .and_then(Value::as_array)
            .is_some_and(|v| !v.is_empty())
            || page.results.iter().map(|r| &r.id).collect::<BTreeSet<_>>()
                != chunk.iter().collect::<BTreeSet<_>>()
            || page.results.len() != chunk.len()
        {
            return Err(fail("hubspot_partial_read"));
        }
        for record in &page.results {
            let media = listing(record)
                .ok_or_else(|| fail("listing_media_invalid"))?
                .media;
            let raw = data["results"]
                .as_array()
                .and_then(|r| r.iter().find(|v| v["id"].as_str() == Some(&record.id)))
                .ok_or_else(|| fail("hubspot_invalid_response"))?;
            dates.insert(record.id.clone(), body_changed_at(raw, media));
            changes.insert(record.id.clone(), listing_changes(raw, media));
        }
    }
    Ok(json!({"dates":dates,"changes":changes}))
}
/// 本文・画像・公開状況の履歴を、案件の出来事に使う。本文・画像の値そのものは返さない。
const BODY_DATES_HISTORY: [&str; 7] = [
    "hrh_kyuujinhyou_honbun",
    "shigotonaiyou",
    "hrh_kyuujinhyou_gazou",
    super::AW_IMAGES,
    "kyuujin_status",
    "baitai_genjoukyou_hrhakkaa",
    "baitai_genjoukyou_airwork",
];
/// 値が前と変わった時刻（古い順、RFC 3339）と、いちばん古い記録の時刻。最初の記録は変更に数えない。
/// HubSpot の履歴は新しい 20 件までなので、それより前の変更は出ない。
/// 同じ時刻に違う値があるときは順番が決まらないので、何も返さない。
fn change_times<T: PartialEq>(
    data: &Value,
    key: &str,
    key_of: impl Fn(&str) -> T,
) -> (Vec<String>, Option<String>) {
    let Some(list) = data["propertiesWithHistory"][key].as_array() else {
        return (vec![], None);
    };
    let mut history: Vec<(chrono::DateTime<chrono::FixedOffset>, &str)> = list
        .iter()
        .filter_map(|v| {
            Some((
                chrono::DateTime::parse_from_rfc3339(v["timestamp"].as_str()?).ok()?,
                v["value"].as_str()?,
            ))
        })
        .collect();
    history.sort_by_key(|entry| entry.0);
    if history
        .windows(2)
        .any(|w| w[0].0 == w[1].0 && w[0].1 != w[1].1)
    {
        return (vec![], None);
    }
    let first = history
        .first()
        .map(|entry| entry.0.with_timezone(&chrono::Utc).to_rfc3339());
    let mut out = Vec::new();
    let mut previous: Option<T> = None;
    for (at, value) in history {
        let key = key_of(value);
        if previous.as_ref().is_some_and(|p| *p != key) {
            out.push(at.with_timezone(&chrono::Utc).to_rfc3339());
        }
        previous = Some(key);
    }
    (out, first)
}
/// 本文の比べ方: 空白（改行・全角空白を含む）だけの違いは変更に数えない。
fn without_spaces(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace()).collect()
}
pub(super) fn listing_changes(data: &Value, media: &str) -> Value {
    let (body, body_first) = change_times(
        data,
        if media == "hrh" {
            "hrh_kyuujinhyou_honbun"
        } else {
            "shigotonaiyou"
        },
        without_spaces,
    );
    let images = match media {
        "hrh" => {
            change_times(data, "hrh_kyuujinhyou_gazou", |v| {
                (super::image_urls(v), super::images_registered_value(v))
            })
            .0
        }
        "airwork" => change_times(data, super::AW_IMAGES, super::aw_images).0,
        _ => vec![],
    };
    // 求人の画面と同じ: 媒体で「公開」から「非公開」になったことを記録した日（HRハッカーで、今が非公開のときだけ）。
    let private_recorded_on = if media == "hrh" {
        super::super::listing_status::summarize(data)["private_recorded_on"].clone()
    } else {
        Value::Null
    };
    json!({
        "body": body,
        "body_first": body_first,
        "images": images,
        "private_recorded_on": private_recorded_on,
        "status": super::status_history(data),
        "started_on": super::super::listing_status::day(data["properties"]["koukai_kaishi_nichiji"].as_str()),
    })
}
pub(in crate::handlers::job_copy_live) async fn read_body_dates(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<ComparisonQuery>,
) -> Result<impl IntoResponse, ReadError> {
    authorized_user(&state, &access, &session).await?;
    let ids: Vec<String> = query.ids.split(',').map(str::to_owned).collect();
    if ids.is_empty() || ids.len() > 50 || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(ReadError(StatusCode::BAD_REQUEST, "listing_filter_invalid"));
    }
    for id in &ids {
        valid_id(id)?;
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(body_dates(service(&access)?, &ids).await?),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn borrowed_page_preserves_body_history_dates() {
        let data = json!({"results":[
            {"id":"1", "properties":{"id_hrhakkaa":"hrh1", "hrh_kyuujinhyou_honbun":"本文"},
             "propertiesWithHistory":{"hrh_kyuujinhyou_honbun":[
                 {"value":"本文", "timestamp":"2026-10-10T00:00:00Z"},
                 {"value":"本文", "timestamp":"2026-10-09T00:00:00Z"},
                 {"value":"旧本文", "timestamp":"2026-10-08T00:00:00Z"}]}},
            {"id":"2", "properties":{"id_airwork":"air2", "shigotonaiyou":"仕事内容"},
             "propertiesWithHistory":{"shigotonaiyou":[
                 {"value":"仕事内容", "timestamp":"2026-10-11T00:00:00Z"}]}}
        ]});
        let page = Page::deserialize(&data).unwrap();
        assert_eq!(
            page.results
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            ["1", "2"]
        );
        assert_eq!(
            page.results[0].value("hrh_kyuujinhyou_honbun"),
            Some("本文")
        );
        assert_eq!(page.results[1].value("shigotonaiyou"), Some("仕事内容"));
        assert_eq!(
            body_changed_at(&data["results"][0], "hrh").as_deref(),
            Some("2026-10-09T00:00:00+00:00")
        );
        assert_eq!(
            body_changed_at(&data["results"][1], "airwork").as_deref(),
            Some("2026-10-11T00:00:00+00:00")
        );
    }

    #[test]
    fn job_copy_only_no_association_errors_count_as_none() {
        let none = json!({"status":"error","category":"OBJECT_NOT_FOUND","subCategory":"crm.associations.NO_ASSOCIATIONS_FOUND","context":{"fromObjectId":["548568732444", 7]}});
        assert_eq!(
            no_association_ids(&none),
            Some(vec!["548568732444".into(), "7".into()])
        );
        let other = json!({"status":"error","category":"RATE_LIMITS","subCategory":"crm.associations.SOMETHING","context":{"fromObjectId":["1"]}});
        assert_eq!(no_association_ids(&other), None);
        let no_ids = json!({"subCategory":"crm.associations.NO_ASSOCIATIONS_FOUND","context":{}});
        assert_eq!(no_association_ids(&no_ids), None);
    }
}
