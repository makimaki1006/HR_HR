//! Read-only, masked phone hearing records. Raw applicant/note IDs never leave this module.
use super::*;
use applicant_reasons::{
    applicant_key, mask_personal_details, OptionLabels, MAX_ITEMS, MAX_TEXT_CHARS,
};
use axum::extract::Path as AxumPath;
use ts_rs::TS;

/// 一次対応 (BPO) が電話で聞く項目 (2026-12-24 追加分は `DISPLAY_ONLY`)。
/// 応募動機・勤務条件の優先順位①〜③の選択式は「応募理由の分類」として別に出すので、ここには入れない。
const FIELDS: &[(&[&str], &str)] = &[
    (&["renrakukanouyoubijikantai"], "連絡可能曜日・時間帯"),
    (&["mensetsukanounichiji"], "面接可能日時"),
    (&["ouboshakaranoshitsumonshubetsu"], "質問の種類"),
    (&["hoyuushikakusentaku"], "保有資格（選択）"),
    (&["hoyuushikaku_hiaringu"], "保有資格"),
    (&["gyoumukeiken"], "業務経験"),
    (&["kanrengyoumukeiken"], "関連業務経験"),
    (&["keikenshasuu"], "経験社数"),
    (
        &["shuugyoujoukyou", "ichijitaiou_shuugyou_joukyou"],
        "就業状況",
    ),
    (&["rishokujikirishokuyoteijiki"], "離職時期・離職予定時期"),
    (&["heiganshasuu"], "併願社数"),
    (&["tashasenkoushinchoku"], "他社選考進捗"),
    (&["shigotosagashinohani"], "仕事探しの範囲"),
    (&["kurumabaikutsuukinkibounoumu"], "車・バイク通勤の希望"),
    (&["tenshokuriyuu"], "転職理由（選択）"),
    (&["genshokumaeshokukaranotenshokuriyuu"], "転職理由"),
    (&["oubodouki"], "応募動機"),
    (&["kinmujoukennoyuusenjuni"], "勤務条件の優先順位"),
    (&["oubonoheiganjoukyou"], "併願状況"),
    (&["kyuujinkensakujouken"], "求人の探し方（検索条件）"),
    (
        &["shigotosagashinohanikoutsuushudan"],
        "仕事探しの範囲・交通手段",
    ),
    (
        &["nyuushakiboujiki", "ichijitaiou_nyuusha_kibou_jiki"],
        "入社希望時期",
    ),
    (&["ichijitaiou_azukatta_shitsumon"], "預かった質問"),
    (&["ichijitaiou_jitai_riyuu"], "辞退理由"),
    (&["ichijitaiou_shokan_memo"], "所感メモ"),
    (&["tokukijikou"], "特記事項"),
    (&["bikou_hiaringu"], "備考"),
];
/// 電話ヒアリングに表示するだけで、応募理由の件数・材料には入れない項目 (2026-12-24 追加)。
/// 画面は応募理由の材料の種類を決まった一覧で読むので、材料を増やすと読み取りが変わる。
const DISPLAY_ONLY: &[&str] = &[
    "renrakukanouyoubijikantai",
    "mensetsukanounichiji",
    "ouboshakaranoshitsumonshubetsu",
    "hoyuushikakusentaku",
    "gyoumukeiken",
    "keikenshasuu",
    "rishokujikirishokuyoteijiki",
    "heiganshasuu",
    "tashasenkoushinchoku",
    "shigotosagashinohani",
    "kurumabaikutsuukinkibounoumu",
    "tenshokuriyuu",
];
#[derive(Debug, Serialize, Deserialize, TS)]
pub struct PhoneHearing {
    pub total_applicants: usize,
    pub items: Vec<PhoneHearingCard>,
    pub truncated: bool,
    /// 選択式・数の項目を、この求人の応募全体で数えたもの（回答のある項目だけ）。
    #[serde(default)]
    pub summary: Vec<PhoneHearingTally>,
}
/// 1 項目の集計。複数選べる項目は、選んだ選択肢ごとに 1 件ずつ数える（足すと回答数より多くなる）。
#[derive(Debug, Serialize, Deserialize, TS)]
pub struct PhoneHearingTally {
    pub label: String,
    /// その項目に答えのある応募の数
    pub answered: usize,
    pub multiple: bool,
    pub options: Vec<PhoneHearingCount>,
}
#[derive(Debug, Serialize, Deserialize, TS)]
pub struct PhoneHearingCount {
    pub label: String,
    pub count: usize,
}
#[derive(Debug, Serialize, Deserialize, TS)]
pub struct PhoneHearingCard {
    pub applicant: String,
    pub application_date: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub gender: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub age: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub prefecture: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub municipality: Option<String>,
    pub media: Option<String>,
    pub multi_listing: bool,
    pub fields: Vec<PhoneHearingField>,
    pub notes: Vec<PhoneHearingNote>,
}
#[derive(Debug, Serialize, Deserialize, TS)]
pub struct PhoneHearingField {
    pub label: String,
    pub text: String,
}
#[derive(Debug, Serialize, Deserialize, TS)]
pub struct PhoneHearingNote {
    pub time: Option<String>,
    pub text: String,
}
fn plain(raw: &str) -> Result<String, ReadError> {
    use lol_html::{element, text, RewriteStrSettings};
    use std::cell::RefCell;
    let cleaned = lol_html::rewrite_str(
        raw,
        RewriteStrSettings {
            element_content_handlers: vec![element!("script, style", |el| {
                el.remove();
                Ok(())
            })],
            ..RewriteStrSettings::default()
        },
    )
    .map_err(|_| fail("hearing_note_invalid"))?;
    let output = RefCell::new(String::new());
    lol_html::rewrite_str(
        &cleaned,
        RewriteStrSettings {
            element_content_handlers: vec![
                element!("br, p, div, li", |_el| {
                    output.borrow_mut().push('\n');
                    Ok(())
                }),
                text!("*", |chunk| {
                    output.borrow_mut().push_str(chunk.as_str());
                    Ok(())
                }),
            ],
            ..RewriteStrSettings::default()
        },
    )
    .map_err(|_| fail("hearing_note_invalid"))?;
    let decoded = html_escape::decode_html_entities(&output.into_inner()).into_owned();
    Ok(decoded.trim().to_owned())
}
fn bounded(raw: &str, truncated: &mut bool) -> String {
    let masked = mask_personal_details(raw.trim());
    if masked.chars().count() > MAX_TEXT_CHARS {
        *truncated = true;
    }
    masked.chars().take(MAX_TEXT_CHARS).collect()
}
fn display(row: &Record, property: &str, labels: &OptionLabels) -> Option<String> {
    let raw = row.value(property)?.trim();
    // 数だけの項目は単位を付ける
    if matches!(property, "keikenshasuu" | "heiganshasuu") && !raw.is_empty() {
        return Some(format!("{raw}社"));
    }
    Some(match labels.get(property) {
        Some(options) => raw
            .split(';')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| {
                options
                    .get(v)
                    .map(String::as_str)
                    .unwrap_or("選択内容を確認できません")
            })
            .collect::<Vec<_>>()
            .join("・"),
        _ => raw.to_owned(),
    })
}
#[allow(clippy::too_many_arguments)] // Pure assembly over separately batched, read-only inputs.
fn extract(
    listing: &str,
    rows: &[Record],
    notes: &[Record],
    note_links: &BTreeMap<String, Vec<String>>,
    multi: &BTreeSet<String>,
    labels: &OptionLabels,
    media_property: Option<&str>,
    total: usize,
) -> Result<PhoneHearing, ReadError> {
    let mut result = PhoneHearing {
        total_applicants: total,
        items: vec![],
        truncated: total > MAX_ITEMS,
        summary: tally(rows, labels),
    };
    let notes: BTreeMap<_, _> = notes.iter().map(|note| (note.id.as_str(), note)).collect();
    for row in rows {
        let mut fields = vec![];
        for (properties, label) in FIELDS {
            let mut values = vec![];
            for property in *properties {
                let Some(value) = display(row, property, labels) else {
                    continue;
                };
                if *property == "bikou_hiaringu" && value.trim_start().starts_with("求人未特定:")
                {
                    continue;
                }
                let value = bounded(&value, &mut result.truncated);
                if !value.is_empty() && !values.contains(&value) {
                    values.push(value);
                }
            }
            if !values.is_empty() {
                fields.push(PhoneHearingField {
                    label: (*label).into(),
                    text: bounded(&values.join("\n"), &mut result.truncated),
                });
            }
        }
        let mut kept_notes = vec![];
        for id in note_links.get(&row.id).into_iter().flatten() {
            let note = notes
                .get(id.as_str())
                .ok_or_else(|| fail("hearing_note_missing"))?;
            let text = plain(note.value("hs_note_body").unwrap_or(""))?;
            if text.is_empty()
                || text.contains("応募者対応メモテンプレート")
                || text.contains("【求人由来の暗黙知（自動コピー）")
            {
                continue;
            }
            kept_notes.push(PhoneHearingNote {
                time: note.value("hs_timestamp").and_then(timestamp),
                text: bounded(&text, &mut result.truncated),
            });
        }
        kept_notes.sort_by(|a, b| a.time.cmp(&b.time));
        if fields.is_empty() && kept_notes.is_empty() {
            continue;
        }
        result.items.push(PhoneHearingCard {
            applicant: applicant_key(listing, &row.id),
            gender: attribute(row, "seibetsu"),
            age: row
                .value("nenrei")
                .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
                .map(str::to_owned),
            prefecture: attribute(row, "todoufuken"),
            municipality: attribute(row, "shikuchouson"),
            application_date: row.application_day().map(|(day, _)| day),
            media: media_property
                .and_then(|p| display(row, p, labels))
                .map(|s| bounded(&s, &mut result.truncated)),
            multi_listing: multi.contains(&row.id),
            fields,
            notes: kept_notes,
        });
    }
    result.items.sort_by(|a, b| {
        b.application_date
            .cmp(&a.application_date)
            .then(a.applicant.cmp(&b.applicant))
    });
    Ok(result)
}
/// 選択式（項目定義に選択肢がある）と数の項目を、応募全体で数える。
/// 選択肢に無い値は数えない（定義が変わった古い値を、別の選択肢に寄せない）。
fn tally(rows: &[Record], labels: &OptionLabels) -> Vec<PhoneHearingTally> {
    const COUNT_PROPERTIES: &[&str] = &["keikenshasuu", "heiganshasuu"];
    let mut output = vec![];
    for (properties, label) in FIELDS {
        let numeric = properties.iter().any(|p| COUNT_PROPERTIES.contains(p));
        if !numeric && !properties.iter().any(|p| labels.contains_key(*p)) {
            continue;
        }
        let mut counts = BTreeMap::<String, usize>::new();
        let mut answered = 0;
        let mut multiple = false;
        for row in rows {
            let mut chosen = BTreeSet::new();
            for property in *properties {
                let Some(raw) = row.value(property).map(str::trim).filter(|v| !v.is_empty()) else {
                    continue;
                };
                if COUNT_PROPERTIES.contains(property) {
                    if let Ok(n) = raw.parse::<u32>() {
                        chosen.insert(if n >= 5 {
                            "5社以上".to_owned()
                        } else {
                            format!("{n}社")
                        });
                    }
                    continue;
                }
                let Some(options) = labels.get(*property) else {
                    continue;
                };
                let values: Vec<_> = raw
                    .split(';')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .collect();
                multiple |= values.len() > 1;
                for value in values {
                    if let Some(option) = options.get(value) {
                        chosen.insert(option.clone());
                    }
                }
            }
            if !chosen.is_empty() {
                answered += 1;
                for option in chosen {
                    *counts.entry(option).or_default() += 1;
                }
            }
        }
        if answered == 0 {
            continue;
        }
        let mut options: Vec<_> = counts
            .into_iter()
            .map(|(label, count)| PhoneHearingCount { label, count })
            .collect();
        if numeric {
            options.sort_by_key(|o| {
                o.label
                    .trim_end_matches("社以上")
                    .trim_end_matches('社')
                    .parse::<u32>()
                    .unwrap_or(u32::MAX)
            });
        } else {
            options.sort_by(|a, b| b.count.cmp(&a.count).then(a.label.cmp(&b.label)));
        }
        output.push(PhoneHearingTally {
            label: (*label).into(),
            answered,
            multiple,
            options,
        });
    }
    output
}
fn attribute(row: &Record, property: &str) -> Option<String> {
    row.value(property).map(mask_personal_details)
}
fn timestamp(raw: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|t| t.to_rfc3339())
        .or_else(|| {
            raw.parse::<i64>()
                .ok()
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|t| t.to_rfc3339())
        })
}
impl JobReadService {
    // Do not fall back to a GET per application. An incomplete association batch is a
    // failed read, never an empty hearing. This also prevents N+1 calls for empty lists.
    async fn hearing_links(
        &self,
        ids: &[String],
        to: &str,
    ) -> Result<BTreeMap<String, Vec<String>>, ReadError> {
        let mut output = BTreeMap::new();
        for chunk in ids.chunks(100) {
            let data = self.request(&format!("/crm/v4/associations/0-421/{to}/batch/read"), &[],
                Some(json!({"inputs":chunk.iter().map(|id|json!({"id":id})).collect::<Vec<_>>()}))).await?;
            if data["errors"]
                .as_array()
                .is_some_and(|errors| !errors.is_empty())
            {
                return Err(fail("hubspot_partial_read"));
            }
            let results = data["results"]
                .as_array()
                .ok_or_else(|| fail("hubspot_invalid_response"))?;
            let expected: BTreeSet<_> = chunk.iter().map(String::as_str).collect();
            let mut seen = BTreeSet::new();
            for result in results {
                let id = result
                    .pointer("/from/id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| fail("hubspot_invalid_response"))?;
                if !expected.contains(id) || !seen.insert(id) || result.get("paging").is_some() {
                    return Err(fail("hubspot_partial_read"));
                }
                let mut targets = BTreeSet::new();
                for target in result["to"]
                    .as_array()
                    .ok_or_else(|| fail("hubspot_invalid_response"))?
                {
                    let id = target["toObjectId"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| target["toObjectId"].as_u64().map(|v| v.to_string()))
                        .ok_or_else(|| fail("hubspot_invalid_response"))?;
                    valid_id(&id).map_err(|_| fail("hubspot_invalid_response"))?;
                    targets.insert(id);
                }
                output.insert(id.to_owned(), targets.into_iter().collect());
            }
            if seen != expected {
                return Err(fail("hubspot_partial_read"));
            }
        }
        Ok(output)
    }
    async fn phone_hearing(&self, listing: &str) -> Result<PhoneHearing, ReadError> {
        serde::Deserialize::deserialize(&self.applicant_bundle(listing).await?["phone_hearing"])
            .map_err(|_| fail("hubspot_invalid_response"))
    }
    /// 応募の束（日付・理由・電話で聞いた内容）。同じ求人は 60 秒、全員で 1 回の読み取りを共有する。
    /// 画面は「応募」と「電話ヒアリング」を別々に呼ぶので、同時に 2 回走らせない。
    /// 全体の締め切りは `APPLICANT_DEADLINE`。超えたら 504 `applicants_timeout`（画面は「読み込めませんでした」と再試行を出す）。
    pub(super) async fn applicant_bundle(&self, listing: &str) -> Result<Value, ReadError> {
        let slot = self.applicants.slot(listing);
        let work = async {
            let mut guard = slot.lock().await;
            if let Some((at, value)) = guard.as_ref() {
                if at.elapsed() < APPLICANT_TTL {
                    return Ok(value.clone());
                }
            }
            let value = self.applicant_bundle_uncached(listing).await?;
            *guard = Some((Instant::now(), value.clone()));
            Ok(value)
        };
        match tokio::time::timeout(APPLICANT_DEADLINE, work).await {
            Ok(result) => result,
            Err(_) => Err(ReadError(StatusCode::GATEWAY_TIMEOUT, "applicants_timeout")),
        }
    }
    async fn applicant_bundle_uncached(&self, listing: &str) -> Result<Value, ReadError> {
        // 応募の関連と、応募の項目定義は互いに待たなくてよい。
        let (ids, definitions) = tokio::join!(
            self.all_associations("0-420", listing, "0-421"),
            self.request("/crm/v3/properties/0-421", &[], None)
        );
        let ids = ids?;
        if ids.is_empty() {
            let hearing = PhoneHearing {
                total_applicants: 0,
                items: vec![],
                truncated: false,
                summary: vec![],
            };
            let mut result = bundle(
                listing,
                &[],
                &OptionLabels::new(),
                &hearing,
                &BTreeSet::new(),
                0,
                None,
            );
            result["selection_options"] = definitions
                .ok()
                .and_then(|d| apply_reasons::parse_options(&d))
                .map(|o| json!(o.definitions))
                .unwrap_or(Value::Null);
            return Ok(result);
        }
        // Resolve media by its definition label, rather than guessing its internal name.
        let definitions = definitions?;
        let select_options = apply_reasons::parse_options(&definitions);
        let definitions = definitions["results"]
            .as_array()
            .ok_or_else(|| fail("hearing_definitions_invalid"))?;
        let media = definitions
            .iter()
            .find(|p| p["label"] == "応募媒体")
            .and_then(|p| p["name"].as_str());
        let mut labels = OptionLabels::new();
        for p in definitions {
            if let Some(name) = p["name"].as_str() {
                if let Some(options) = p["options"]
                    .as_array()
                    .filter(|v| p["type"] == "enumeration" || !v.is_empty())
                {
                    labels.insert(
                        name.to_owned(),
                        options
                            .iter()
                            .filter_map(|o| {
                                Some((
                                    o["value"].as_str()?.to_owned(),
                                    o["label"].as_str()?.to_owned(),
                                ))
                            })
                            .collect(),
                    );
                }
            }
        }
        let mut properties: Vec<&str> =
            FIELDS.iter().flat_map(|(p, _)| p.iter().copied()).collect();
        properties.extend([
            "yingmuri",
            super::deal_summary::CREATED,
            "seibetsu",
            "nenrei",
            "todoufuken",
            "shikuchouson",
        ]);
        properties.extend(applicant_reasons::PROPERTIES);
        properties.extend(apply_reasons::SELECT_PROPERTIES);
        // 同じ人の見分けにだけ使う（応答・ログには出さない）。
        properties.extend(super::deal_summary::IDENTITY_PROPERTIES);
        if let Some(media) = media {
            properties.push(media);
        }
        // All records contribute to the denominator; only bounded, masked texts leave the server.
        let selected = ids.clone();
        // 応募本体・メモの関連・求人票の関連は互いに待たずに同時に読む。
        let (rows, note_links, listing_links) = tokio::join!(
            self.batch("0-421", &selected, &properties),
            self.hearing_links(&selected, "notes"),
            self.hearing_links(&selected, "0-420")
        );
        let (all_rows, mut note_links, listing_links) = (rows?, note_links?, listing_links?);
        // 同じ求人への同じ人の 2 件目以降は数えない（件数・日別・応募者構成・応募の理由・電話ヒアリング）。
        // 2 件目以降の電話ヒアリング・メモ・理由・属性は、残す 1 件に寄せて出す（消さない・同じ人なら 1 回）。
        // 出来事の一覧には 2 件目以降も残すので、日付と寄せた先の日付と印だけを `repeat_entries` で返す。
        let (rows, repeats) = super::deal_summary::merge_repeat_applications(all_rows);
        let repeat_ids: BTreeSet<String> = repeats.iter().map(|(r, _)| r.id.clone()).collect();
        for (repeat, to) in &repeats {
            if let Some(notes) = note_links.remove(&repeat.id) {
                let entry = note_links.entry(to.clone()).or_default();
                for note in notes {
                    if !entry.contains(&note) {
                        entry.push(note);
                    }
                }
            }
        }
        let note_ids: Vec<_> = note_links
            .values()
            .flatten()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let notes = self
            .batch("notes", &note_ids, &["hs_note_body", "hs_timestamp"])
            .await?;
        let multi = listing_links
            .into_iter()
            .filter(|(id, ids)| ids.len() > 1 && !repeat_ids.contains(id))
            .map(|(id, _)| id)
            .collect();
        let counted = ids.len() - repeat_ids.len();
        let hearing = extract(
            listing,
            &rows,
            &notes,
            &note_links,
            &multi,
            &labels,
            media,
            counted,
        )?;
        let mut result = bundle(listing, &rows, &labels, &hearing, &multi, counted, media);
        result["repeat_entries"] = repeat_entries(listing, &rows, &repeats);
        result["selection_options"] = select_options
            .map(|o| json!(o.definitions))
            .unwrap_or(Value::Null);
        Ok(result)
    }
}
// Shared response: the exact same batched records supply events, reasons and hearings.
fn bundle(
    listing: &str,
    rows: &[Record],
    labels: &OptionLabels,
    hearing: &PhoneHearing,
    multi: &BTreeSet<String>,
    total: usize,
    media: Option<&str>,
) -> Value {
    let fetched = chrono::Utc::now().to_rfc3339();
    let mut reasons = applicant_reasons::extract_with_labels(
        listing,
        rows,
        fetched.clone(),
        Some(labels),
        applicant_reasons::OptionLabelsStatus::Unavailable,
    );
    reasons.multi_listing_applicants =
        Some(multi.iter().map(|id| applicant_key(listing, id)).collect());
    let cards: BTreeMap<_, _> = hearing
        .items
        .iter()
        .map(|card| (card.applicant.as_str(), card))
        .collect();
    // These additional sources use the same missing/blank/nonblank rules as reason fields.
    for (properties, label) in FIELDS.iter().filter(|(p, _)| {
        !applicant_reasons::TEXT_PROPERTIES.contains(&p[0]) && !DISPLAY_ONLY.contains(&p[0])
    }) {
        let property = properties[0];
        let mut counts = applicant_reasons::SourceCounts::default();
        for row in rows {
            let card = cards.get(applicant_key(listing, &row.id).as_str());
            let text = card
                .and_then(|c| c.fields.iter().find(|f| f.label == *label))
                .map(|f| f.text.clone());
            if let Some(text) = text {
                counts.nonblank += 1;
                add_reason(&mut reasons, listing, row, property, text);
            } else if properties
                .iter()
                .any(|p| row.properties.get(*p).is_some_and(Option::is_some))
            {
                counts.blank += 1;
            } else {
                counts.missing += 1;
            }
        }
        reasons.total_source_values += total;
        reasons.missing += counts.missing;
        reasons.blank += counts.blank;
        reasons.source_counts.insert(property.into(), counts);
    }
    let mut counts = applicant_reasons::SourceCounts::default();
    for row in rows {
        let notes = cards
            .get(applicant_key(listing, &row.id).as_str())
            .map(|c| &c.notes);
        let text = notes
            .into_iter()
            .flatten()
            .filter(|n| n.text.contains("【架電】"))
            .map(|n| n.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            counts.missing += 1;
        } else {
            counts.nonblank += 1;
            add_reason(
                &mut reasons,
                listing,
                row,
                "call_notes",
                text.chars().take(MAX_TEXT_CHARS).collect(),
            );
        }
    }
    reasons.total_source_values += total;
    reasons.missing += counts.missing;
    reasons.source_counts.insert("call_notes".into(), counts);
    reasons.truncated |= hearing.truncated;
    let (days, from_created) = super::deal_summary::days_of(rows);
    let (by_date, missing) = super::deal_summary::count_by_date(&days);
    let people: Vec<_> = rows.iter().zip(days).map(|(row, day)| json!({
        "key":applicant_key(listing, &row.id), "date":day,
        "selections":apply_reasons::SELECT_PROPERTIES.iter().map(|p| {
            let values: BTreeSet<_> = row.value(p).unwrap_or("").split(';').map(str::trim)
                .filter(|v| !v.is_empty() && !apply_reasons::is_unset(v, labels.get(*p).and_then(|o| o.get(*v)).map(String::as_str)))
                .map(|v| mask_personal_details(v).chars().take(applicant_reasons::MAX_VALUE_CHARS).collect::<String>()).collect();
            ((*p).to_owned(), values.into_iter().collect::<Vec<_>>())
        }).collect::<BTreeMap<_,_>>(),
        "gender":attribute(row,"seibetsu"), "age":row.value("nenrei").filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit())),
        "prefecture":attribute(row,"todoufuken"), "municipality":attribute(row,"shikuchouson"),
        "media":media.and_then(|p| display(row,p,labels)).map(|s| mask_personal_details(&s))
    })).collect();
    let mut hearing = serde_json::to_value(hearing).expect("serializable hearing");
    hearing["items"]
        .as_array_mut()
        .expect("hearing items")
        .truncate(MAX_ITEMS);
    json!({"listing_id":listing,"total":total,"missing_date":missing,"created_date_count":from_created,"by_date":by_date,
        "applications":people,"applicant_reasons":reasons,"phone_hearing":hearing,"fetched_at":fetched})
}
/// 同じ方の 2 回目以降の応募。出来事の一覧に「数に入れません」と添えるため、鍵・日付・記録を寄せた
/// 1 件目の応募の日付（`first_date`）だけを返す（氏名・電話・メール・生年月日・属性は出さない）。
fn repeat_entries(listing: &str, kept: &[Record], repeats: &[(Record, String)]) -> Value {
    let first: BTreeMap<&str, Option<String>> = kept
        .iter()
        .map(|r| (r.id.as_str(), r.application_day().map(|(day, _)| day)))
        .collect();
    json!(repeats
        .iter()
        .map(|(row, to)| json!({
            "key": applicant_key(listing, &row.id),
            "date": row.application_day().map(|(day, _)| day),
            "first_date": first.get(to.as_str()).cloned().flatten(),
            "repeat": true,
        }))
        .collect::<Vec<_>>())
}
fn add_reason(
    reasons: &mut applicant_reasons::Reasons,
    listing: &str,
    row: &Record,
    property: &str,
    text: String,
) {
    if reasons.items.len() >= MAX_ITEMS {
        reasons.truncated = true;
        return;
    }
    reasons.items.push(applicant_reasons::Reason {
        id: applicant_key(listing, &format!("{}:{property}", row.id)),
        applicant: Some(applicant_key(listing, &row.id)),
        text,
        source: "hubspot".into(),
        source_property: property.into(),
        application_date: row.application_day().map(|(day, _)| day),
        collected_at: None,
        version_id: None,
    });
}
/// 求人ごとの応募の束の 60 秒キャッシュ（全員で共有。最大 64 件）。
type Slot = Arc<tokio::sync::Mutex<Option<(Instant, Value)>>>;
#[derive(Default)]
pub(super) struct ApplicantCache {
    slots: std::sync::Mutex<BTreeMap<String, Slot>>,
}
impl ApplicantCache {
    fn slot(&self, listing: &str) -> Slot {
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slots.len() >= 64 && !slots.contains_key(listing) {
            // 使われていない（誰も待っていない）古い枠から捨てる。
            let stale: Vec<_> = slots
                .iter()
                .filter(|(_, slot)| Arc::strong_count(slot) == 1)
                .map(|(key, _)| key.clone())
                .take(16)
                .collect();
            for key in stale {
                slots.remove(&key);
            }
        }
        slots.entry(listing.to_owned()).or_default().clone()
    }
}
const APPLICANT_TTL: Duration = Duration::from_secs(60);
/// 画面の待ち（45 秒）より短くして、画面が先に諦める前にサーバーが答える。
#[cfg(not(test))]
pub(super) const APPLICANT_DEADLINE: Duration = Duration::from_secs(40);
#[cfg(test)]
pub(super) const APPLICANT_DEADLINE: Duration = Duration::from_millis(400);

pub(super) async fn read_applicants(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    AxumPath(id): AxumPath<String>,
) -> Result<impl IntoResponse, ReadError> {
    authorized_user(&state, &access, &session).await?;
    valid_id(&id)?;
    let result = listings::service(&access)?.applicant_bundle(&id).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(result)))
}

pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    AxumPath(id): AxumPath<String>,
) -> Result<impl IntoResponse, ReadError> {
    authorized_user(&state, &access, &session).await?;
    valid_id(&id)?;
    let result = listings::service(&access)?.phone_hearing(&id).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(result)))
}

#[cfg(test)]
mod bundle_cache_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 架空の HubSpot。応募 2 件の求人 "10" だけを返し、呼ばれた回数を数える。
    async fn serve(
        calls: Arc<AtomicUsize>,
        delay: Duration,
    ) -> (JobReadService, tokio::task::JoinHandle<()>) {
        serve_with(calls, delay, false).await
    }
    /// `repeat`: 応募 203（11/05）を足す。202（10/02）と同じ人（電話の書き方だけ違う）。
    async fn serve_with(
        calls: Arc<AtomicUsize>,
        delay: Duration,
        repeat: bool,
    ) -> (JobReadService, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new().fallback(axum::routing::any(
            move |uri: axum::http::Uri, body: axum::body::Bytes| {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(delay).await;
                    let path = uri.path().to_owned();
                    let value = if path.ends_with("/associations/0-421") {
                        if repeat {
                            json!({"results":[{"toObjectId":201},{"toObjectId":202},{"toObjectId":203}]})
                        } else {
                            json!({"results":[{"toObjectId":201},{"toObjectId":202}]})
                        }
                    } else if path == "/crm/v3/properties/0-421" {
                        json!({"results":apply_reasons::SELECT_PROPERTIES.iter().map(|p| json!({"name":p,"options":[
                            {"value":"second","label":"選択肢B","displayOrder":2},
                            {"value":"unset","label":"未設定","displayOrder":0},
                            {"value":"first","label":"選択肢A","displayOrder":1}]})).collect::<Vec<_>>()})
                    } else if path == "/crm/v3/objects/0-421/batch/read" {
                        let body: Value = serde_json::from_slice(&body).unwrap();
                        for property in apply_reasons::SELECT_PROPERTIES {
                            assert!(body["properties"].as_array().unwrap().contains(&json!(property)));
                        }
                        if repeat {
                            json!({"results":[
                                {"id":"201","properties":{"yingmuri":"2026-10-01","denwabangou":"080-0000-3333"}},
                                {"id":"202","properties":{"yingmuri":"2026-10-02","ouboshashimei":"架空 次郎","denwabangou":"090-0000-2222"}},
                                {"id":"203","properties":{"yingmuri":"2026-11-05","ouboshashimei":"架空次郎","denwabangou":"09000002222","seibetsu":"男性","kanrengyoumukeiken":"倉庫で5年"}}]})
                        } else {
                            json!({"results":[
                                {"id":"201","properties":{"yingmuri":"2026-10-01","oubodouki_1":"second;first;second;unset","kinmujoukennoyuusenjuni_1":"first","kinmujoukennoyuusenjuni_2":"second","kinmujoukennoyuusenjuni_3":"first"}},
                                {"id":"202","properties":{"yingmuri":"2026-10-02"}}]})
                        }
                    } else if repeat && path.ends_with("/0-421/0-420/batch/read") {
                        // 2 件目（203）は別の求人にも付いている。
                        json!({"results":[
                            {"from":{"id":"201"},"to":[{"toObjectId":10}]},
                            {"from":{"id":"202"},"to":[{"toObjectId":10}]},
                            {"from":{"id":"203"},"to":[{"toObjectId":10},{"toObjectId":11}]}]})
                    } else if path.ends_with("/0-421/notes/batch/read")
                        || path.ends_with("/0-421/0-420/batch/read")
                    {
                        let ids: &[&str] = if repeat { &["201", "202", "203"] } else { &["201", "202"] };
                        json!({"results": ids.iter().map(|id| json!({"from":{"id":id},"to":[]})).collect::<Vec<_>>()})
                    } else if path == "/crm/v3/objects/notes/batch/read" {
                        json!({"results":[]})
                    } else {
                        panic!("unexpected {path}");
                    };
                    axum::Json(value)
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service =
            JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (service, server)
    }

    #[tokio::test]
    async fn the_same_person_twice_is_counted_once_and_kept_only_as_a_marked_event() {
        let (service, server) =
            serve_with(Arc::new(AtomicUsize::new(0)), Duration::ZERO, true).await;
        let bundle = service.applicant_bundle("10").await.unwrap();
        // 3 件の応募のうち 203 は 202 と同じ人: 件数は 2、日別も 2 件。
        assert_eq!(bundle["total"], 2);
        assert_eq!(bundle["by_date"], json!({"2026-10-01": 1, "2026-10-02": 1}));
        assert_eq!(bundle["applications"].as_array().unwrap().len(), 2);
        assert_eq!(bundle["phone_hearing"]["total_applicants"], 2);
        // 2 件目にだけあった電話ヒアリングと性別は、1 件目（202、10/02）に寄せて出す。
        let first = applicant_key("10", "202");
        let card = bundle["phone_hearing"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["applicant"] == json!(first))
            .expect("hearing card of the first application");
        assert!(card["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["label"] == "関連業務経験" && f["text"] == "倉庫で5年"));
        assert_eq!(
            bundle["phone_hearing"]["items"].as_array().unwrap().len(),
            1
        );
        let person = bundle["applications"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["key"] == json!(first))
            .unwrap();
        assert_eq!(person["gender"], "男性");
        // 2 件目は複数の求人に付いているが、数えないので複数求人の一覧にも入れない。
        assert_eq!(
            bundle["applicant_reasons"]["multi_listing_applicants"],
            json!([])
        );
        // 出来事に出すための印だけ（鍵・日付・寄せた先の日付・repeat）。
        assert_eq!(
            bundle["repeat_entries"],
            json!([{"key": applicant_key("10", "203"), "date": "2026-11-05", "first_date": "2026-10-02", "repeat": true}])
        );
        let text = bundle.to_string();
        for secret in ["架空", "090-0000-2222", "09000002222", "080-0000-3333"] {
            assert!(
                !text.contains(secret),
                "{secret} must not be in the response"
            );
        }
        server.abort();
    }

    #[test]
    fn repeat_entries_carry_only_a_key_a_date_and_the_mark() {
        let row = Record {
            id: "203".into(),
            properties: [
                ("yingmuri", "2026-11-05"),
                ("ouboshashimei", "架空 太郎"),
                ("denwabangou", "090-0000-1111"),
                ("meeruadoresu", "taro@example.test"),
                ("seinengappi", "1990-04-01"),
                ("seibetsu", "男性"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), Some(v.to_owned())))
            .collect(),
        };
        let first = Record {
            id: "202".into(),
            properties: [("yingmuri".to_owned(), Some("2026-11-02".to_owned()))].into(),
        };
        let value = repeat_entries("10", &[first], &[(row, "202".into())]);
        assert_eq!(
            value,
            json!([{"key": applicant_key("10", "203"), "date": "2026-11-05", "first_date": "2026-11-02", "repeat": true}])
        );
    }

    #[tokio::test]
    async fn same_listing_is_read_once_for_two_screens_and_counts_by_date() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (service, server) = serve(calls.clone(), Duration::ZERO).await;
        let (a, b) = tokio::join!(
            service.applicant_bundle("10"),
            service.applicant_bundle("10")
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(
            a["selection_options"]["oubodouki_1"],
            json!([
                {"value":"first","label":"選択肢A","display_order":1},
                {"value":"second","label":"選択肢B","display_order":2}
            ])
        );
        assert_eq!(
            a["applications"][0]["selections"],
            json!({
                "oubodouki_1":["first","second"], "kinmujoukennoyuusenjuni_1":["first"],
                "kinmujoukennoyuusenjuni_2":["second"], "kinmujoukennoyuusenjuni_3":["first"]
            })
        );
        assert_eq!(a["applications"][1]["selections"]["oubodouki_1"], json!([]));
        assert_eq!(a["total"], 2);
        assert_eq!(a["by_date"], json!({"2026-10-01":1,"2026-10-02":1}));
        assert_eq!(a["fetched_at"], b["fetched_at"], "二度目は同じ結果を使う");
        // 関連 1 + 定義 1 + 応募本体 1 + メモ関連 1 + 求人票関連 1 + メモ本体 1 (メモが 0 件でも呼ぶ場合あり)
        let first = calls.load(Ordering::SeqCst);
        assert!((5..=6).contains(&first), "calls = {first}");
        service.applicant_bundle("10").await.unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            first,
            "60 秒以内は読み直さない"
        );
        server.abort();
    }

    #[tokio::test]
    async fn a_read_that_takes_too_long_ends_with_a_timeout_instead_of_hanging() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (service, server) = serve(calls, Duration::from_millis(250)).await;
        let started = tokio::time::Instant::now();
        let error = service.applicant_bundle("10").await.unwrap_err();
        assert_eq!(
            (error.0, error.1),
            (StatusCode::GATEWAY_TIMEOUT, "applicants_timeout")
        );
        assert_eq!(error.1, "applicants_timeout");
        assert!(started.elapsed() < APPLICANT_DEADLINE + Duration::from_millis(400));
        server.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(id: &str, values: Value) -> Record {
        serde_json::from_value(json!({"id": id, "properties": values})).unwrap()
    }
    #[test]
    fn selected_values_and_definition_order_use_the_same_bundle_as_attributes() {
        let definitions = json!({"results":apply_reasons::SELECT_PROPERTIES.iter().map(|name| json!({
            "name":name,"options":[
                {"value":"second","label":"合成の選択肢B","displayOrder":2},
                {"value":"first","label":"合成の選択肢A","displayOrder":1}
            ]})).collect::<Vec<_>>()});
        let options = apply_reasons::parse_options(&definitions).unwrap();
        assert_eq!(
            options.definitions["oubodouki_1"][0],
            json!({"value":"first","label":"合成の選択肢A","display_order":1})
        );
        let rows = vec![record(
            "101",
            json!({"yingmuri":"2026-09-18", "seibetsu":"女性",
            "oubodouki_1":"second;first;second;unset", "kinmujoukennoyuusenjuni_1":"first",
            "kinmujoukennoyuusenjuni_2":"second", "kinmujoukennoyuusenjuni_3":"first"}),
        )];
        let multi = BTreeSet::new();
        let hearing = extract(
            "30",
            &rows,
            &[],
            &BTreeMap::new(),
            &multi,
            &options.labels,
            None,
            1,
        )
        .unwrap();
        let data = bundle("30", &rows, &options.labels, &hearing, &multi, 1, None);
        assert_eq!(
            data["applications"][0]["selections"],
            json!({"oubodouki_1":["first","second"],
            "kinmujoukennoyuusenjuni_1":["first"], "kinmujoukennoyuusenjuni_2":["second"],
            "kinmujoukennoyuusenjuni_3":["first"]})
        );
        assert_eq!(data["applications"][0]["gender"], "女性");
        assert_eq!(data["by_date"], json!({"2026-09-18":1}));
    }
    #[test]
    fn bounded_output_keeps_all_applications_in_source_counts() {
        let rows: Vec<_> = (1..=501)
            .map(|i| {
                record(
                    &i.to_string(),
                    json!({"yingmuri":"2026-10-01", "kinmujoukennoyuusenjuni":"休日"}),
                )
            })
            .collect();
        let labels = OptionLabels::new();
        let multi = BTreeSet::from(["1".to_owned(), "501".to_owned()]);
        let hearing = extract(
            "30",
            &rows,
            &[],
            &BTreeMap::new(),
            &multi,
            &labels,
            None,
            rows.len(),
        )
        .unwrap();
        let data = bundle("30", &rows, &labels, &hearing, &multi, rows.len(), None);
        assert_eq!(data["applications"].as_array().unwrap().len(), 501);
        assert_eq!(
            data["phone_hearing"]["items"].as_array().unwrap().len(),
            500
        );
        assert_eq!(
            data["applicant_reasons"]["source_counts"]["kinmujoukennoyuusenjuni"],
            json!({"nonblank":501,"blank":0,"missing":0})
        );
        assert_eq!(
            data["applicant_reasons"]["items"].as_array().unwrap().len(),
            500
        );
        assert_eq!(data["applicant_reasons"]["truncated"], true);
        assert_eq!(
            data["applicant_reasons"]["multi_listing_applicants"],
            json!([applicant_key("30", "1"), applicant_key("30", "501")])
        );
        assert_eq!(data["applications"][500]["key"], applicant_key("30", "501"));
    }
    #[test]
    fn work_condition_priority_is_counted_once_as_a_reason_and_still_shown_in_the_hearing() {
        let rows = vec![
            record(
                "101",
                json!({"yingmuri":"2026-10-01", "kinmujoukennoyuusenjuni":"通勤と休日", "honnin_kibou_kinyuuran":"日勤のみ", "genshokumaeshokukaranotenshokuriyuu":"人間関係"}),
            ),
            record("102", json!({"yingmuri":"2026-10-02"})),
        ];
        let labels = OptionLabels::new();
        let multi = BTreeSet::new();
        let hearing =
            extract("30", &rows, &[], &BTreeMap::new(), &multi, &labels, None, 2).unwrap();
        let data = bundle("30", &rows, &labels, &hearing, &multi, 2, None);
        let reasons = &data["applicant_reasons"];
        let of = |p: &str| {
            reasons["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["source_property"] == p)
                .map(|i| i["text"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(of("kinmujoukennoyuusenjuni"), ["通勤と休日"]);
        assert_eq!(of("honnin_kibou_kinyuuran"), ["日勤のみ"]);
        assert_eq!(of("genshokumaeshokukaranotenshokuriyuu"), ["人間関係"]);
        assert_eq!(
            reasons["source_counts"]["kinmujoukennoyuusenjuni"],
            json!({"nonblank":1,"blank":0,"missing":1})
        );
        assert_eq!(
            reasons["source_counts"]["honnin_kibou_kinyuuran"],
            json!({"nonblank":1,"blank":0,"missing":1})
        );
        // total_source_values counts each source once: 8 reasons sources + 12 hearing sources + call notes.
        assert_eq!(reasons["total_source_values"], json!(2 * 21));
        assert_eq!(reasons["items"].as_array().unwrap().len(), 3);
        let card = &data["phone_hearing"]["items"][0];
        assert!(card["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["label"] == "勤務条件の優先順位" && f["text"] == "通勤と休日"));
    }
    #[test]
    fn three_fictional_applications_share_keys_attributes_reasons_hearings_and_notes() {
        let rows = vec![
            record(
                "101",
                json!({"yingmuri":"2026-10-01", "seibetsu":"女性", "nenrei":"38", "todoufuken":"大分県", "shikuchouson":"大分市", "oubodouki":"研修を希望", "kinmujoukennoyuusenjuni":"通勤と休日", "media":"求人検索サイト"}),
            ),
            record(
                "102",
                json!({"yingmuri":"2026-10-02", "seibetsu":"男性", "nenrei":"42", "ichijitaiou_shokan_memo":"  ", "bikou_hiaringu":"求人未特定: 自動取込"}),
            ),
            record("103", json!({"yingmuri":"2026-10-03"})),
        ];
        let notes = vec![record(
            "201",
            json!({"hs_note_body":"<p>【架電】給与を確認</p>"}),
        )];
        let links = BTreeMap::from([("103".into(), vec!["201".into()])]);
        let labels = OptionLabels::new();
        let multi = BTreeSet::new();
        let hearing = extract(
            "30",
            &rows,
            &notes,
            &links,
            &multi,
            &labels,
            Some("media"),
            3,
        )
        .unwrap();
        let data = bundle("30", &rows, &labels, &hearing, &multi, 3, Some("media"));
        let legacy = applicant_reasons::extract("30", &rows, "2026-10-03T00:00:00Z".into());
        assert_eq!(data["total"], 3);
        assert_eq!(data["by_date"]["2026-10-01"], 1);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(data["applications"][i]["key"], applicant_key("30", &row.id));
        }
        let first = applicant_key("30", "101");
        let last = applicant_key("30", "103");
        assert_eq!(legacy.items[0].applicant.as_deref(), Some(first.as_str()));
        let cards = data["phone_hearing"]["items"].as_array().unwrap();
        let card = cards.iter().find(|c| c["applicant"] == first).unwrap();
        assert_eq!(card["gender"], "女性");
        assert_eq!(card["age"], "38");
        assert_eq!(card["municipality"], "大分市");
        assert_eq!(data["applications"][0]["gender"], card["gender"]);
        assert_eq!(data["applications"][0]["media"], card["media"]);
        assert_eq!(cards.len(), 2);
        assert_eq!(
            cards.iter().find(|c| c["applicant"] == last).unwrap()["notes"][0]["text"],
            "【架電】給与を確認"
        );
        let reasons = &data["applicant_reasons"];
        assert!(reasons["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["applicant"] == first && r["text"] == "通勤と休日"));
        assert!(reasons["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["applicant"] == last && r["text"] == "【架電】給与を確認"));
        assert_eq!(
            reasons["source_counts"]["call_notes"],
            json!({"nonblank":1,"blank":0,"missing":2})
        );
        assert_eq!(
            reasons["source_counts"]["ichijitaiou_shokan_memo"],
            json!({"nonblank":0,"blank":1,"missing":2})
        );
        assert_eq!(reasons["source_counts"]["bikou_hiaringu"]["nonblank"], 0);
    }
    #[test]
    fn filters_automatic_content_labels_choices_and_omits_empty_fields() {
        let rows = vec![record(
            "101",
            json!({"yingmuri":"2026-10-03", "bikou_hiaringu":"求人未特定: 自動取込", "ichijitaiou_shuugyou_joukyou":"working", "oubodouki":"研修があるため", "hoyuushikaku_hiaringu":null, "tokukijikou":"  ", "media":"search"}),
        )];
        let notes = vec![
            record(
                "201",
                json!({"hs_note_body":"<p>応募者対応メモテンプレート</p>","hs_timestamp":"2026-10-03T01:00:00Z"}),
            ),
            record(
                "202",
                json!({"hs_note_body":"<div>【求人由来の暗黙知（自動コピー）】研修</div>"}),
            ),
            record(
                "203",
                json!({"hs_note_body":"<p>【架電】休日を優先<br>研修 &amp; 見学を希望</p>","hs_timestamp":"2026-10-03T03:00:00Z"}),
            ),
            record(
                "204",
                json!({"hs_note_body":"<p>【折り返し】来月から希望</p>","hs_timestamp":"2026-10-03T02:00:00Z"}),
            ),
        ];
        let links = BTreeMap::from([(
            "101".into(),
            vec!["201".into(), "202".into(), "203".into(), "204".into()],
        )]);
        let labels = BTreeMap::from([
            (
                "ichijitaiou_shuugyou_joukyou".into(),
                BTreeMap::from([("working".into(), "在職中".into())]),
            ),
            (
                "media".into(),
                BTreeMap::from([("search".into(), "求人検索サイト".into())]),
            ),
        ]);
        let out = extract(
            "30",
            &rows,
            &notes,
            &links,
            &BTreeSet::from(["101".into()]),
            &labels,
            Some("media"),
            1,
        )
        .unwrap();
        assert_eq!(out.total_applicants, 1);
        assert_eq!(out.items.len(), 1);
        let card = &out.items[0];
        assert_eq!(
            card.fields
                .iter()
                .map(|f| (f.label.as_str(), f.text.as_str()))
                .collect::<Vec<_>>(),
            vec![("就業状況", "在職中"), ("応募動機", "研修があるため")]
        );
        assert_eq!(card.media.as_deref(), Some("求人検索サイト"));
        assert_eq!(card.application_date.as_deref(), Some("2026-10-03"));
        assert!(card.multi_listing);
        assert_eq!(card.notes.len(), 2);
        assert_eq!(card.notes[0].text, "【折り返し】来月から希望");
        assert_eq!(card.notes[1].text, "【架電】休日を優先\n研修 & 見学を希望");
        assert_eq!(
            card.notes[1].time.as_deref(),
            Some("2026-10-03T03:00:00+00:00")
        );
        assert_eq!(card.applicant, applicant_key("30", "101"));
        assert!(!out.truncated);
    }
    /// 一次対応が電話で聞く項目 (選択式・数・自由記述) が、選択肢の名前と単位付きで並ぶ。
    /// 表示だけの項目は、応募理由の材料・件数に入らない。
    #[test]
    fn hearing_choices_are_counted_across_applicants() {
        let rows = vec![
            record(
                "1",
                json!({"tenshokuriyuu":"pay;hours","heiganshasuu":"2","gyoumukeiken":"none"}),
            ),
            record(
                "2",
                json!({"tenshokuriyuu":"pay","heiganshasuu":"7","gyoumukeiken":"old"}),
            ),
            record("3", json!({"tenshokuriyuu":"","heiganshasuu":"0"})),
        ];
        let labels = BTreeMap::from([
            (
                "tenshokuriyuu".into(),
                BTreeMap::from([
                    ("pay".into(), "給与／手当".into()),
                    ("hours".into(), "勤務時間".into()),
                ]),
            ),
            (
                "gyoumukeiken".into(),
                BTreeMap::from([("none".into(), "経験なし".into())]),
            ),
        ]);
        let summary = tally(&rows, &labels);
        let get = |label: &str| summary.iter().find(|t| t.label == label).unwrap();
        let reason = get("転職理由（選択）");
        assert_eq!((reason.answered, reason.multiple), (2, true));
        let counts: Vec<_> = reason
            .options
            .iter()
            .map(|o| (o.label.as_str(), o.count))
            .collect();
        assert_eq!(counts, [("給与／手当", 2), ("勤務時間", 1)]);
        let rivals: Vec<_> = get("併願社数")
            .options
            .iter()
            .map(|o| (o.label.as_str(), o.count))
            .collect();
        assert_eq!(rivals, [("0社", 1), ("2社", 1), ("5社以上", 1)]);
        // 定義に無い値（old）は数えない
        assert_eq!(get("業務経験").answered, 1);
        assert!(summary.iter().all(|t| t.label != "車・バイク通勤の希望"));
    }
    #[test]
    fn first_response_hearing_fields_are_shown_with_labels() {
        let rows = vec![record(
            "101",
            json!({"yingmuri":"2026-12-20",
                "hoyuushikakusentaku":"forklift;ordinary_at", "hoyuushikaku_hiaringu":"玉掛け",
                "gyoumukeiken":"lt1", "keikenshasuu":"3", "rishokujikirishokuyoteijiki":"within_month",
                "heiganshasuu":"2", "tashasenkoushinchoku":"interview",
                "shigotosagashinohani":"to30", "kurumabaikutsuukinkibounoumu":"yes",
                "tenshokuriyuu":"pay", "ouboshakaranoshitsumonshubetsu":"dorm",
                "ichijitaiou_azukatta_shitsumon":"寮の空きはあるか"}),
        )];
        let opt = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(v, l)| ((*v).into(), (*l).into()))
                .collect()
        };
        let labels = BTreeMap::from([
            (
                "hoyuushikakusentaku".into(),
                opt(&[
                    ("forklift", "フォークリフト運転技能講習"),
                    ("ordinary_at", "普通自動車免許（AT限定）"),
                ]),
            ),
            ("gyoumukeiken".into(), opt(&[("lt1", "経験あり／1年未満")])),
            (
                "rishokujikirishokuyoteijiki".into(),
                opt(&[("within_month", "今月中に離職予定")]),
            ),
            (
                "tashasenkoushinchoku".into(),
                opt(&[("interview", "面接予定あり")]),
            ),
            (
                "shigotosagashinohani".into(),
                opt(&[("to30", "0分～30分くらいまで")]),
            ),
            (
                "kurumabaikutsuukinkibounoumu".into(),
                opt(&[("yes", "はい")]),
            ),
            ("tenshokuriyuu".into(), opt(&[("pay", "給与／手当")])),
            (
                "ouboshakaranoshitsumonshubetsu".into(),
                opt(&[("dorm", "寮")]),
            ),
        ]);
        let out = extract(
            "30",
            &rows,
            &[],
            &BTreeMap::new(),
            &BTreeSet::new(),
            &labels,
            None,
            1,
        )
        .unwrap();
        let fields: Vec<(&str, &str)> = out.items[0]
            .fields
            .iter()
            .map(|f| (f.label.as_str(), f.text.as_str()))
            .collect();
        assert_eq!(
            fields,
            vec![
                ("質問の種類", "寮"),
                (
                    "保有資格（選択）",
                    "フォークリフト運転技能講習・普通自動車免許（AT限定）"
                ),
                ("保有資格", "玉掛け"),
                ("業務経験", "経験あり／1年未満"),
                ("経験社数", "3社"),
                ("離職時期・離職予定時期", "今月中に離職予定"),
                ("併願社数", "2社"),
                ("他社選考進捗", "面接予定あり"),
                ("仕事探しの範囲", "0分～30分くらいまで"),
                ("車・バイク通勤の希望", "はい"),
                ("転職理由（選択）", "給与／手当"),
                ("預かった質問", "寮の空きはあるか"),
            ]
        );
        let bundle = bundle("30", &rows, &labels, &out, &BTreeSet::new(), 1, None);
        let sources = &bundle["applicant_reasons"]["source_counts"];
        for property in DISPLAY_ONLY {
            assert!(
                sources.get(*property).is_none(),
                "{property} は応募理由の材料に入れない"
            );
        }
        assert_eq!(sources["hoyuushikaku_hiaringu"]["nonblank"], 1);
    }
    #[test]
    fn no_record_is_empty_and_long_unicode_text_is_explicitly_partial() {
        let empty = record(
            "101",
            json!({"bikou_hiaringu":"求人未特定: 自動取込", "oubodouki":null}),
        );
        let out = extract(
            "30",
            &[empty],
            &[],
            &BTreeMap::new(),
            &BTreeSet::new(),
            &OptionLabels::new(),
            None,
            1,
        )
        .unwrap();
        assert_eq!(out.items.len(), 0);
        assert_eq!(out.total_applicants, 1);
        let long = record("102", json!({"tokukijikou":"働".repeat(2001)}));
        let out = extract(
            "30",
            &[long],
            &[],
            &BTreeMap::new(),
            &BTreeSet::new(),
            &OptionLabels::new(),
            None,
            501,
        )
        .unwrap();
        assert_eq!(out.items[0].fields[0].text, "働".repeat(2000));
        assert!(out.truncated);
    }
    #[tokio::test]
    async fn batches_applications_and_notes_and_propagates_read_failures() {
        use axum::{http::Uri, routing::any};
        use std::sync::atomic::{AtomicBool, Ordering};
        let requests = Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
        let broken = Arc::new(AtomicBool::new(false));
        let (seen, error) = (requests.clone(), broken.clone());
        let app = Router::new().fallback(any(move |uri: Uri, body: axum::body::Bytes| {
            let (seen, error) = (seen.clone(), error.clone());
            async move {
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let path = uri.path().to_owned();
                seen.lock().unwrap().push((path.clone(), body));
                let reply = match path.as_str() {
                    "/crm/v4/objects/0-420/30/associations/0-421" => json!({"results":[{"toObjectId":101},{"toObjectId":102}]}),
                    "/crm/v3/properties/0-421" => json!({"results":[
                        {"name":"ichijitaiou_shuugyou_joukyou","type":"enumeration","options":[{"value":"working","label":"在職中"}]},
                        {"name":"synthetic_media","label":"応募媒体","type":"enumeration","options":[{"value":"search","label":"求人検索サイト"}]}
                    ]}),
                    "/crm/v3/objects/0-421/batch/read" => json!({"results":[
                        {"id":"101","properties":{"yingmuri":"2026-10-01","ichijitaiou_shuugyou_joukyou":"working","synthetic_media":"search","bikou_hiaringu":"求人未特定: 自動注記"}},
                        {"id":"102","properties":{"yingmuri":"2026-10-03","oubodouki":"研修を希望"}}
                    ]}),
                    "/crm/v4/associations/0-421/notes/batch/read" => json!({"results":[
                        {"from":{"id":"101"},"to":[{"toObjectId":201},{"toObjectId":202},{"toObjectId":203}]},
                        {"from":{"id":"102"},"to":[]}
                    ]}),
                    "/crm/v4/associations/0-421/0-420/batch/read" => json!({"results":[
                        {"from":{"id":"101"},"to":[{"toObjectId":30},{"toObjectId":31}]},
                        {"from":{"id":"102"},"to":[{"toObjectId":30}]}
                    ]}),
                    "/crm/v3/objects/notes/batch/read" if error.load(Ordering::SeqCst) => json!({"results":[]}),
                    "/crm/v3/objects/notes/batch/read" => json!({"results":[
                        {"id":"201","properties":{"hs_note_body":"応募者対応メモテンプレート"}},
                        {"id":"202","properties":{"hs_note_body":"【求人由来の暗黙知（自動コピー）】研修"}},
                        {"id":"203","properties":{"hs_note_body":"<p>【架電】見学を希望</p>","hs_timestamp":"2026-10-01T01:00:00Z"}}
                    ]}),
                    _ => panic!("unexpected fixture path: {path}"),
                };
                Json(reply)
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let service = JobReadService::for_test(base);
        let result = service.phone_hearing("30").await.unwrap();
        assert_eq!(result.total_applicants, 2);
        assert_eq!(result.items.len(), 2);
        assert_eq!(
            result.items[0].application_date.as_deref(),
            Some("2026-10-03")
        );
        assert_eq!(result.items[1].fields[0].text, "在職中");
        assert_eq!(result.items[1].fields.len(), 1);
        assert_eq!(result.items[1].notes[0].text, "【架電】見学を希望");
        assert_eq!(result.items[1].notes.len(), 1);
        assert!(result.items[1].multi_listing);
        let seen = requests.lock().unwrap().clone();
        let reads: Vec<_> = seen
            .iter()
            .filter(|(path, _)| path.ends_with("/batch/read"))
            .collect();
        assert_eq!(reads.len(), 4);
        assert_eq!(
            reads
                .iter()
                .filter(|(p, _)| p.ends_with("objects/notes/batch/read"))
                .count(),
            1
        );
        assert!(reads
            .iter()
            .filter(|(p, _)| p.ends_with("objects/0-421/batch/read"))
            .all(|(_, b)| b["inputs"].as_array().unwrap().len() == 2));
        broken.store(true, Ordering::SeqCst);
        // 60 秒のキャッシュを通さず、読み取りそのものの失敗が伝わることを確かめる。
        assert_eq!(
            service
                .applicant_bundle_uncached("30")
                .await
                .unwrap_err()
                .code(),
            "hubspot_partial_read"
        );
        server.abort();
    }
    #[test]
    fn html_is_decoded_without_executable_content_and_unknown_choices_are_not_internal_codes() {
        assert_eq!(
            plain("<p>見学 &amp; 研修</p><script>隠す文</script><style>隠す様式</style>").unwrap(),
            "見学 & 研修"
        );
        let labels = BTreeMap::from([("ichijitaiou_shuugyou_joukyou".into(), BTreeMap::new())]);
        let row = record(
            "101",
            json!({"ichijitaiou_shuugyou_joukyou":"removed_choice"}),
        );
        assert_eq!(
            display(&row, "ichijitaiou_shuugyou_joukyou", &labels).as_deref(),
            Some("選択内容を確認できません")
        );
    }
}
