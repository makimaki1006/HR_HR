//! 受け渡しの HubSpot のファイルを、RL03 の `ingest` に渡せる JSONL に変換する。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL11-hubspot-export.md`
//! 受け渡しの形: `docs/rikurozi_ops/data-request.md` 3 章
//!
//! - 外部サービスにはつながらない（API を呼ばない。鍵・環境変数も読まない）。読むのは手元のファイルだけ。
//! - 取引名・会社名・通話の本文は読まない。取り込みの名前は `deal-{ID}`・`company-{ID}` にする。
//! - 通話の相手番号は、受け渡しの側でも末尾 9 桁にしてあるが、もう一度 [`tail9`] にかける。
//! - エラーに出るのはファイル名・ID・件数だけ（入力の値・本文は出さない）。
//!
//! 構成:
//! - 読み込み（JSON の形・`manifest.json` の件数）
//! - 純粋な計算（行の組み立て）
//! - 書き出し（1 行 = RL03 の 1 レコード。会社 → 取引 → 取引の履歴 → 取引のつながり → 通話）

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Write;
use std::path::Path;

// ---------------------------------------------------------------------------
// 読む項目（決まっている名前だけを読む。ほかのキーは読まない）
// ---------------------------------------------------------------------------

/// 取引の `properties` のうち、変換が読む名前。
const DEAL_READ_PROPERTIES: [&str; 5] = [
    "pipeline",
    "dealstage",
    "createdate",
    "hs_lastmodifieddate",
    "hubspot_owner_id",
];

/// 取引の `properties` のうち、応答にキーがあるものだけを出す名前（RL03 と RL16 の許可リスト）。
const DEAL_OUT_PROPERTIES: [&str; 17] = [
    "contract_type",
    "number_of_sales",
    "shoudanzokusei",
    "hs_object_source",
    "hs_object_source_detail_1",
    "aposyutokubi",
    "bpo_appo_date",
    "contract_start_date",
    "scheduled_business_meeting_date",
    // 2026-12-19 RL34 で追加（アポのランク・アポの自動判定の区分。値は文字列のまま持つ）。
    "talk_apo_rank",
    "apo_ai_grade",
    // 2026-12-21 RL41 で追加（CS の応募・面接・内定・採用の数。値は文字列のまま持つ）。
    "oubo",
    "mensetu",
    "naite",
    "syoudaku",
    // 2026-12-21 RL42 で追加（契約満了日。HubSpot の型は date。値は文字列のまま持つ）。
    "contract_expiration_date",
    // 2026-12-22 RL44 で追加（CS 提案内容メモ。本文は持たず、記入の有無だけを出す。`MEMO_FLAG_PROPERTIES`）。
    "teian",
];

/// 本文を持たず、記入の有無だけを出す項目（RL44）。空でなければ `"1"`、空・無しは null。
/// メモには人の名前や連絡先が入りうるので、取り込みの DB に本文を入れない。
pub(crate) const MEMO_FLAG_PROPERTIES: [&str; 1] = ["teian"];

/// 受け渡しの `manifest.json` の `extra_deal_properties` で足した項目に付ける頭（RL44）。
/// `extra.<HubSpot の内部名>` の名前で `properties` に出し、取り込み（`ingest`）はこの頭の名前を受け付ける。
pub(crate) const EXTRA_PREFIX: &str = "extra.";

/// `extra_deal_properties` に書ける数の上限（RL44）。
const EXTRA_MAX: usize = 20;

/// 取引の `propertiesWithHistory` のうち、変換が読む名前。
const HISTORY_KEYS: [&str; 16] = [
    "dealstage",
    "pipeline",
    "hubspot_owner_id",
    "consultant",
    "aposyutokusya",
    "bpo_26",
    "bpo_56",
    "bpo_51",
    "nitteigiri",
    "shoudanzokusei",
    "aposyutokubi",
    "bpo_appo_date",
    // RL41（応募〜採用の数の変更履歴。HubSpot は 1 項目 20 件まで）。
    "oubo",
    "mensetu",
    "naite",
    "syoudaku",
];

/// `deal_history.roles` に出すキー（この順）。
const ROLE_KEYS: [&str; 5] = [
    "hubspot_owner_id",
    "consultant",
    "aposyutokusya",
    "bpo_26",
    "bpo_56",
];

/// `deal_history.properties` に出すキー（この順）。
const HISTORY_PROPERTY_KEYS: [&str; 9] = [
    "bpo_51",
    "nitteigiri",
    "shoudanzokusei",
    "aposyutokubi",
    "bpo_appo_date",
    // RL41
    "oubo",
    "mensetu",
    "naite",
    "syoudaku",
];

/// 通話の `properties` のうち、変換が読む名前（本文は読まない）。
const CALL_READ_PROPERTIES: [&str; 6] = [
    "hs_timestamp",
    "hs_call_direction",
    "hubspot_owner_id",
    "hs_call_duration",
    "hs_call_to_number",
    "hs_lastmodifieddate",
];

/// 定義の消えたステージのとき、パイプラインの履歴をどこまで遡るか（秒）。
const PIPELINE_LOOKBACK_SECONDS: i64 = 5;

// ---------------------------------------------------------------------------
// 公開する型と関数
// ---------------------------------------------------------------------------

/// 変換の結果（CLI の出力の 1 行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExportSummary {
    /// 出した会社の行数。
    pub companies: usize,
    /// 出した取引の行数。
    pub deals: usize,
    /// 出した取引の履歴の行数。
    pub deal_histories: usize,
    /// 出した取引のつながりの行数。
    pub deal_links: usize,
    /// 出した通話の行数。
    pub calls: usize,
    /// 捨てた関連の数（出していない取引を指すもの。`deal_ids` と `contact_deal_ids` の両方）。
    pub dropped_deal_refs: usize,
    /// 対象のパイプラインに入っていない取引の数。
    pub excluded_deals: usize,
    /// 外向きでないため出さなかった通話の数。
    pub skipped_calls: usize,
}

impl fmt::Display for ExportSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "companies={} deals={} deal_histories={} deal_links={} calls={} dropped_deal_refs={} excluded_deals={} skipped_calls={}",
            self.companies,
            self.deals,
            self.deal_histories,
            self.deal_links,
            self.calls,
            self.dropped_deal_refs,
            self.excluded_deals,
            self.skipped_calls
        )
    }
}

/// 番号から数字だけを取り出した末尾 9 桁。9 桁に満たなければ `None`。
///
/// 受け渡しの側でも同じ処理をしてあるが、出し忘れがあっても取り込みに入らないよう、もう一度かける。
pub fn tail9(number: &str) -> Option<String> {
    let digits: Vec<char> = number.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 9 {
        return None;
    }
    Some(digits[digits.len() - 9..].iter().collect())
}

/// 受け渡しのディレクトリ（`data-request.md` 3.2 の形）を読み、RL03 の取り込みの形の JSONL を `out` に書く。
///
/// - `manifest.json` が無い・`format` が 1 でないときはエラー。
/// - `pipelines.json` が無いときはエラー（無いまま進むと、履歴の `pipeline` が推定か `unknown` になる）。
/// - `counts.deals` / `counts.calls` が中身の合計と合わないときはエラー（途中で切れた受け渡しを取り込まない）。
/// - JSON として読めないファイルがあるときはエラー（ファイル名だけ出す）。
/// - すべてのファイルを読んでから 1 行目を書く（`manifest.json` の件数・JSON の形は、1 行も書く前に確かめる）。
///   行は 1 つずつ `out` に書く（数十万件の取引・通話でも、行を全部メモリに持たない）。
pub fn export_dir(in_dir: &Path, out: &mut dyn Write) -> Result<ExportSummary> {
    let manifest = read_manifest(in_dir)?;
    let stage_pipelines = read_stage_pipelines(in_dir)?;
    let (deals_total, deals) = read_deals(in_dir, &manifest.extra_deal_properties)?;
    let (calls_total, calls) = read_calls(in_dir)?;
    if manifest.deals != Some(deals_total as u64) || manifest.calls != Some(calls_total as u64) {
        bail!("manifest の件数と合いません（deals / calls）");
    }
    let deal_company = read_assoc(in_dir, "assoc-deals-companies-")?;
    let deal_deal = read_assoc(in_dir, "assoc-deals-deals-")?;
    let call_deal = read_assoc(in_dir, "assoc-calls-deals-")?;
    let call_contact = read_assoc(in_dir, "assoc-calls-contacts-")?;
    let contact_deal = read_assoc(in_dir, "assoc-contacts-deals-")?;

    let mut summary = ExportSummary::default();

    // 出した取引（対象のパイプラインのもの）。ID の数値の昇順。
    let mut kept: Vec<&DealRecord> = Vec::new();
    for deal in deals.values() {
        let pipeline = deal.properties.get("pipeline").and_then(Value::as_str);
        if pipeline.is_some_and(|name| manifest.pipelines.contains(name)) {
            kept.push(deal);
        } else {
            summary.excluded_deals += 1;
        }
    }
    kept.sort_by(|a, b| id_key(&a.id).cmp(&id_key(&b.id)));
    let kept_by_id: HashMap<&str, &DealRecord> =
        kept.iter().map(|deal| (deal.id.as_str(), *deal)).collect();

    // 取引 → 会社（主の会社。無ければ ID の数値がいちばん小さい会社）。
    let mut company_of_deal: HashMap<&str, Option<String>> = HashMap::new();
    let mut company_ids: HashSet<String> = HashSet::new();
    for deal in &kept {
        let company = pick_company(deal_company.get(deal.id.as_str()));
        if let Some(id) = &company {
            company_ids.insert(id.clone());
        }
        company_of_deal.insert(deal.id.as_str(), company);
    }

    // ここから先は、行を 1 つずつ `out` に書く（行を全部メモリに持たない）。
    // `out` がファイルでも小さく何度も書かないよう、中でまとめて書く。
    let mut writer = std::io::BufWriter::new(out);

    // 会社（出した取引に出てくる会社だけ。ID の数値の昇順）。
    for id in sorted_ids(company_ids) {
        let mut data = Map::new();
        data.insert("name".to_string(), Value::String(format!("company-{id}")));
        write_row(&mut writer, &envelope("company", &id, None, data))?;
        summary.companies += 1;
    }

    // 取引。
    for deal in &kept {
        let company = company_of_deal
            .get(deal.id.as_str())
            .cloned()
            .flatten()
            .map(Value::String)
            .unwrap_or(Value::Null);
        let data = deal_data(deal, company);
        write_row(
            &mut writer,
            &envelope("deal", &deal.id, updated_of(&deal.properties), data),
        )?;
        summary.deals += 1;
    }

    // 取引の履歴（出した取引ごとに 1 行。履歴が空でも出す）。
    for deal in &kept {
        let data = history_data(deal, &stage_pipelines);
        write_row(
            &mut writer,
            &envelope("deal_history", &deal.id, updated_of(&deal.properties), data),
        )?;
        summary.deal_histories += 1;
    }

    // 取引のつながり（B が計上のパイプライン・A がそれ以外。両方が出した取引）。
    let mut pairs: HashSet<(String, String)> = HashSet::new();
    for (from, refs) in &deal_deal {
        let Some(from_deal) = kept_by_id.get(from.as_str()) else {
            continue;
        };
        let from_accounting = is_accounting(from_deal, &manifest);
        for to in refs {
            let Some(to_deal) = kept_by_id.get(to.id.as_str()) else {
                continue;
            };
            if is_accounting(to_deal, &manifest) && !from_accounting {
                pairs.insert((from.clone(), to.id.clone()));
            }
        }
    }
    let mut pairs: Vec<(String, String)> = pairs.into_iter().collect();
    pairs.sort_by(|a, b| {
        id_key(&a.0)
            .cmp(&id_key(&b.0))
            .then(id_key(&a.1).cmp(&id_key(&b.1)))
    });
    for (from, to) in &pairs {
        let mut data = Map::new();
        data.insert("from_deal_id".to_string(), Value::String(from.clone()));
        data.insert("to_deal_id".to_string(), Value::String(to.clone()));
        data.insert(
            "link_type".to_string(),
            Value::String("accounting".to_string()),
        );
        let external_id = format!("{from}:{to}:accounting");
        write_row(
            &mut writer,
            &envelope("deal_link", &external_id, None, data),
        )?;
        summary.deal_links += 1;
    }

    // 通話（ID の数値の昇順）。
    let mut call_list: Vec<&CallRecord> = calls.values().collect();
    call_list.sort_by(|a, b| id_key(&a.id).cmp(&id_key(&b.id)));
    for call in call_list {
        let direction = call
            .properties
            .get("hs_call_direction")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if direction != "OUTBOUND" {
            summary.skipped_calls += 1;
            continue;
        }

        // 関連（出していない取引を指すものは捨てて数える）。
        let mut deal_ids: HashSet<String> = HashSet::new();
        if let Some(refs) = call_deal.get(call.id.as_str()) {
            for to in refs {
                if kept_by_id.contains_key(to.id.as_str()) {
                    deal_ids.insert(to.id.clone());
                } else {
                    summary.dropped_deal_refs += 1;
                }
            }
        }
        let mut contact_deal_ids: HashSet<String> = HashSet::new();
        if let Some(contacts) = call_contact.get(call.id.as_str()) {
            for contact in contacts {
                let Some(refs) = contact_deal.get(contact.id.as_str()) else {
                    continue;
                };
                for to in refs {
                    if kept_by_id.contains_key(to.id.as_str()) {
                        contact_deal_ids.insert(to.id.clone());
                    } else {
                        summary.dropped_deal_refs += 1;
                    }
                }
            }
        }

        let data = call_data(call, direction, deal_ids, contact_deal_ids);
        write_row(
            &mut writer,
            &envelope("call", &call.id, updated_of(&call.properties), data),
        )?;
        summary.calls += 1;
    }

    writer.flush().map_err(|_| anyhow!("行を書き出せません"))?;
    Ok(summary)
}

// ---------------------------------------------------------------------------
// 読み込み
// ---------------------------------------------------------------------------

/// `manifest.json`。
struct Manifest {
    pipelines: HashSet<String>,
    accounting_pipelines: HashSet<String>,
    /// `counts.deals`（無い・整数でないときは `None` → 件数が合わない）。
    deals: Option<u64>,
    /// `counts.calls`。
    calls: Option<u64>,
    /// 受け渡しの側が足した取引の項目（`extra_deal_properties`。RL44）。無ければ空。
    extra_deal_properties: Vec<String>,
}

fn read_manifest(in_dir: &Path) -> Result<Manifest> {
    const NAME: &str = "manifest.json";
    if !in_dir.join(NAME).exists() {
        bail!("manifest.json がありません");
    }
    let value = read_json(in_dir, NAME)?;
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("manifest.json の形が違います"))?;
    if object.get("format").and_then(Value::as_i64) != Some(1) {
        bail!("manifest.json の format が 1 ではありません");
    }
    let pipelines = string_set(object.get("pipelines"))
        .ok_or_else(|| anyhow!("manifest.json の pipelines がありません"))?;
    let accounting_pipelines = string_set(object.get("accounting_pipelines"))
        .ok_or_else(|| anyhow!("manifest.json の accounting_pipelines がありません"))?;
    let counts = object.get("counts");
    let deals = counts
        .and_then(|counts| counts.get("deals"))
        .and_then(Value::as_u64);
    let calls = counts
        .and_then(|counts| counts.get("calls"))
        .and_then(Value::as_u64);
    let extra_deal_properties = extra_names(object.get("extra_deal_properties"))?;
    Ok(Manifest {
        pipelines,
        accounting_pipelines,
        deals,
        calls,
        extra_deal_properties,
    })
}

/// 取引 1 件（読む項目だけ）。
struct DealRecord {
    id: String,
    properties: Map<String, Value>,
    history: HashMap<String, Vec<HistoryEntry>>,
}

/// 通話 1 件（読む項目だけ）。
struct CallRecord {
    id: String,
    properties: Map<String, Value>,
}

/// 履歴の 1 件。`timestamp` は HubSpot が返した形のまま、`at` は並び替え用。
struct HistoryEntry {
    value: Option<String>,
    timestamp: String,
    at: DateTime<Utc>,
}

/// `deals-batch-*.json` を名前の順に読む。同じ ID が 2 回出たら後のファイルのものを使う。
///
/// 戻り値は（`results` の合計の件数, ID → 取引）。
fn read_deals(in_dir: &Path, extra: &[String]) -> Result<(usize, HashMap<String, DealRecord>)> {
    let extra_names: Vec<&str> = extra.iter().map(String::as_str).collect();
    let mut total = 0usize;
    let mut deals: HashMap<String, DealRecord> = HashMap::new();
    for name in list_files(in_dir, "deals-batch-")? {
        let value = read_json(in_dir, &name)?;
        for (index, item) in results_of(&value, &name)?.iter().enumerate() {
            total += 1;
            let object = item
                .as_object()
                .ok_or_else(|| record_shape_error(&name, index))?;
            let id = record_id(object, &name, index)?;
            let mut properties = pick(object.get("properties"), &DEAL_READ_PROPERTIES, &name, &id)?;
            for (key, value) in pick(object.get("properties"), &DEAL_OUT_PROPERTIES, &name, &id)? {
                properties.insert(key, value);
            }
            for (key, value) in pick(object.get("properties"), &extra_names, &name, &id)? {
                properties.insert(format!("{EXTRA_PREFIX}{key}"), value);
            }
            let history = read_history(object.get("propertiesWithHistory"), &name, &id)?;
            deals.insert(
                id.clone(),
                DealRecord {
                    id,
                    properties,
                    history,
                },
            );
        }
    }
    Ok((total, deals))
}

/// `calls-search-*.json` を名前の順に読む。同じ ID が 2 回出たら最初のものを使う。
///
/// 戻り値は（`results` の合計の件数, ID → 通話）。
fn read_calls(in_dir: &Path) -> Result<(usize, HashMap<String, CallRecord>)> {
    let mut total = 0usize;
    let mut calls: HashMap<String, CallRecord> = HashMap::new();
    for name in list_files(in_dir, "calls-search-")? {
        let value = read_json(in_dir, &name)?;
        for (index, item) in results_of(&value, &name)?.iter().enumerate() {
            total += 1;
            let object = item
                .as_object()
                .ok_or_else(|| record_shape_error(&name, index))?;
            let id = record_id(object, &name, index)?;
            let properties = pick(object.get("properties"), &CALL_READ_PROPERTIES, &name, &id)?;
            calls
                .entry(id.clone())
                .or_insert(CallRecord { id, properties });
        }
    }
    Ok((total, calls))
}

/// `propertiesWithHistory` のうち、読む項目だけを読む。時刻が読めないときはエラー。
fn read_history(
    value: Option<&Value>,
    file: &str,
    id: &str,
) -> Result<HashMap<String, Vec<HistoryEntry>>> {
    let mut out: HashMap<String, Vec<HistoryEntry>> = HashMap::new();
    let Some(value) = value else {
        return Ok(out);
    };
    if value.is_null() {
        return Ok(out);
    }
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("propertiesWithHistory の形が違います（{file} / deal {id}）"))?;
    for key in HISTORY_KEYS {
        let Some(items) = object.get(key) else {
            continue;
        };
        let Some(items) = items.as_array() else {
            bail!("履歴の形が違います（{file} / deal {id} / {key}）");
        };
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            let Some(entry) = item.as_object() else {
                bail!("履歴の形が違います（{file} / deal {id} / {key}）");
            };
            let timestamp = entry
                .get("timestamp")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(at) = parse_timestamp(timestamp) else {
                bail!("履歴の時刻の形が違います（{file} / deal {id} / {key}）");
            };
            entries.push(HistoryEntry {
                value: entry.get("value").and_then(text_of),
                timestamp: timestamp.to_string(),
                at,
            });
        }
        out.insert(key.to_string(), entries);
    }
    Ok(out)
}

/// 関連（v4 の `{"results":[{"from":{"id"},"to":[{"toObjectId","associationTypes"}]}]}`）。
///
/// 同じ `from` が複数のファイルに出たら、ファイルの名前の順に足す。
/// ただし同じ (from, to) の組は 1 回だけ持つ（検索のページ・期間の重なりで同じ組が 2 回出ても、
/// 捨てた関連を 2 倍に数えない）。
/// `errors`（関連が無い ID。category は OBJECT_NOT_FOUND）は読まない。`errors` があっても止めない。
struct ToRef {
    id: String,
    /// `associationTypes` に `typeId` 5（主の会社）があるか。
    primary: bool,
}

fn read_assoc(in_dir: &Path, prefix: &str) -> Result<HashMap<String, Vec<ToRef>>> {
    let mut out: HashMap<String, Vec<ToRef>> = HashMap::new();
    for name in list_files(in_dir, prefix)? {
        let value = read_json(in_dir, &name)?;
        for (index, item) in assoc_results(&value, &name)?.iter().enumerate() {
            let object = item
                .as_object()
                .ok_or_else(|| record_shape_error(&name, index))?;
            let from = object
                .get("from")
                .and_then(|from| from.get("id"))
                .and_then(id_text)
                .ok_or_else(|| {
                    anyhow!("from の ID がありません（{name} の {} 件目）", index + 1)
                })?;
            let refs = out.entry(from).or_default();
            if let Some(items) = object.get("to").and_then(Value::as_array) {
                for target in items {
                    let Some(target) = target.as_object() else {
                        continue;
                    };
                    let Some(id) = target.get("toObjectId").and_then(id_text) else {
                        continue;
                    };
                    let primary = target
                        .get("associationTypes")
                        .and_then(Value::as_array)
                        .is_some_and(|types| {
                            types
                                .iter()
                                .any(|kind| kind.get("typeId").and_then(Value::as_i64) == Some(5))
                        });
                    // 同じ (from, to) の組は 1 回だけ持つ。どちらかに `typeId` 5 があれば主の会社。
                    match refs.iter_mut().find(|existing| existing.id == id) {
                        Some(existing) => existing.primary |= primary,
                        None => refs.push(ToRef { id, primary }),
                    }
                }
            }
        }
    }
    Ok(out)
}

/// `pipelines.json` の ステージ ID → パイプライン ID（同じステージ ID が複数のパイプラインにあれば最初のもの）。
///
/// ファイルが無いときはエラー（`manifest.json` と同じく、途中で切れた受け渡しを受け付けない。
/// 無いまま進むと、すべてのステージが「定義の消えたステージ」になり、履歴の `pipeline` が
/// 推定か `unknown` に変わって、取り込みも通ってしまう）。
fn read_stage_pipelines(in_dir: &Path) -> Result<HashMap<String, String>> {
    const NAME: &str = "pipelines.json";
    if !in_dir.join(NAME).exists() {
        bail!("{NAME} がありません");
    }
    let mut out: HashMap<String, String> = HashMap::new();
    let value = read_json(in_dir, NAME)?;
    for pipeline in results_of(&value, NAME)? {
        let Some(pipeline_id) = pipeline.get("id").and_then(id_text) else {
            continue;
        };
        let Some(stages) = pipeline.get("stages").and_then(Value::as_array) else {
            continue;
        };
        for stage in stages {
            if let Some(stage_id) = stage.get("id").and_then(id_text) {
                out.entry(stage_id).or_insert_with(|| pipeline_id.clone());
            }
        }
    }
    Ok(out)
}

/// `{prefix}*.json` のファイル名（名前の順）。
fn list_files(in_dir: &Path, prefix: &str) -> Result<Vec<String>> {
    let entries =
        std::fs::read_dir(in_dir).map_err(|_| anyhow!("受け渡しのディレクトリを読めません"))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| anyhow!("受け渡しのディレクトリを読めません"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(prefix) && name.ends_with(".json") {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// 受け渡しの 1 ファイルを読む。JSON として読めなければエラー（ファイル名だけ出す）。
fn read_json(in_dir: &Path, name: &str) -> Result<Value> {
    let bytes =
        std::fs::read(in_dir.join(name)).map_err(|_| anyhow!("ファイルを読めません（{name}）"))?;
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("JSON として読めません（{name}）"))
}

/// `results` の配列。
fn results_of<'a>(value: &'a Value, file: &str) -> Result<&'a Vec<Value>> {
    value
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("results がありません（{file}）"))
}

/// 関連ファイルの `results` の配列。
///
/// v4 の batch read は、関連が無い ID を `errors`（category は OBJECT_NOT_FOUND）で返す。
/// そのため `errors` があるファイルは、`results` が無くても（全部が関連無しでも）空として読む。
/// `errors` が無く `results` も無いファイルは、形の違うファイルとしてエラーにする。
fn assoc_results<'a>(value: &'a Value, file: &str) -> Result<&'a [Value]> {
    match value.get("results") {
        Some(Value::Array(items)) => Ok(items),
        None | Some(Value::Null) if has_errors(value) => Ok(&[]),
        _ => bail!("results がありません（{file}）"),
    }
}

/// `errors` に 1 件以上あるか。
fn has_errors(value: &Value) -> bool {
    value
        .get("errors")
        .and_then(Value::as_array)
        .is_some_and(|errors| !errors.is_empty())
}

fn record_shape_error(file: &str, index: usize) -> anyhow::Error {
    anyhow!("レコードの形が違います（{file} の {} 件目）", index + 1)
}

/// レコードの `id`。
fn record_id(object: &Map<String, Value>, file: &str, index: usize) -> Result<String> {
    object
        .get("id")
        .and_then(id_text)
        .ok_or_else(|| anyhow!("ID がありません（{file} の {} 件目）", index + 1))
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 取引の `data`。
fn deal_data(deal: &DealRecord, company_id: Value) -> Map<String, Value> {
    let mut data = Map::new();
    data.insert(
        "name".to_string(),
        Value::String(format!("deal-{}", deal.id)),
    );
    if let Some(pipeline) = deal.properties.get("pipeline").and_then(Value::as_str) {
        data.insert("pipeline".to_string(), Value::String(pipeline.to_string()));
    }
    if let Some(stage) = non_empty(deal.properties.get("dealstage")) {
        data.insert("stage".to_string(), Value::String(stage));
    }
    if let Some(created_at) = non_empty(deal.properties.get("createdate")) {
        data.insert("created_at".to_string(), Value::String(created_at));
    }
    data.insert(
        "owner_id".to_string(),
        non_empty(deal.properties.get("hubspot_owner_id"))
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    data.insert("company_id".to_string(), company_id);

    let mut properties = Map::new();
    for name in DEAL_OUT_PROPERTIES {
        let Some(value) = deal.properties.get(name) else {
            continue;
        };
        let text = non_empty(Some(value));
        let text = if MEMO_FLAG_PROPERTIES.contains(&name) {
            // 本文は出さない（記入の有無だけ。空白だけのメモは空とみなす）。
            text.filter(|t| !t.trim().is_empty())
                .map(|_| "1".to_string())
        } else {
            text
        };
        properties.insert(
            name.to_string(),
            text.map(Value::String).unwrap_or(Value::Null),
        );
    }
    // 受け渡しの側が足した項目（RL44）。`extra.` の頭を付けた名前のまま出す。
    for (key, value) in &deal.properties {
        if key.starts_with(EXTRA_PREFIX) {
            properties.insert(
                key.clone(),
                non_empty(Some(value))
                    .map(Value::String)
                    .unwrap_or(Value::Null),
            );
        }
    }
    data.insert("properties".to_string(), Value::Object(properties));
    data
}

/// 取引の履歴の `data`（`stages`・`roles`・`properties`）。
fn history_data(
    deal: &DealRecord,
    stage_pipelines: &HashMap<String, String>,
) -> Map<String, Value> {
    let mut data = Map::new();

    // ステージ（時刻の昇順）。
    let mut stages = Vec::new();
    for entry in sorted_history(deal, "dealstage") {
        let stage = entry.value.clone().unwrap_or_default();
        let pipeline = resolve_pipeline(
            &stage,
            entry.at,
            stage_pipelines,
            deal.history.get("pipeline"),
        );
        let mut row = Map::new();
        row.insert("pipeline".to_string(), Value::String(pipeline));
        row.insert("stage".to_string(), Value::String(stage));
        row.insert(
            "entered_at".to_string(),
            Value::String(entry.timestamp.clone()),
        );
        stages.push(Value::Object(row));
    }
    data.insert("stages".to_string(), Value::Array(stages));

    // 担当（履歴が無いキーは出さない）。
    let mut roles = Map::new();
    for key in ROLE_KEYS {
        let rows: Vec<Value> = sorted_history(deal, key)
            .into_iter()
            .map(|entry| {
                let mut row = Map::new();
                row.insert(
                    "owner_id".to_string(),
                    entry
                        .value
                        .clone()
                        .filter(|value| !value.is_empty())
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                );
                row.insert("at".to_string(), Value::String(entry.timestamp.clone()));
                Value::Object(row)
            })
            .collect();
        if !rows.is_empty() {
            roles.insert(key.to_string(), Value::Array(rows));
        }
    }
    data.insert("roles".to_string(), Value::Object(roles));

    // 項目（履歴が無いキーは出さない）。
    let mut properties = Map::new();
    for key in HISTORY_PROPERTY_KEYS {
        let rows: Vec<Value> = sorted_history(deal, key)
            .into_iter()
            .map(|entry| {
                let mut row = Map::new();
                row.insert(
                    "value".to_string(),
                    entry
                        .value
                        .clone()
                        .filter(|value| !value.is_empty())
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                );
                row.insert("at".to_string(), Value::String(entry.timestamp.clone()));
                Value::Object(row)
            })
            .collect();
        if !rows.is_empty() {
            properties.insert(key.to_string(), Value::Array(rows));
        }
    }
    data.insert("properties".to_string(), Value::Object(properties));

    data
}

/// 通話の `data`（本文は出さない）。
fn call_data(
    call: &CallRecord,
    direction: &str,
    deal_ids: HashSet<String>,
    contact_deal_ids: HashSet<String>,
) -> Map<String, Value> {
    let mut data = Map::new();
    if let Some(occurred_at) = non_empty(call.properties.get("hs_timestamp")) {
        data.insert("occurred_at".to_string(), Value::String(occurred_at));
    }
    data.insert(
        "direction".to_string(),
        Value::String(direction.to_string()),
    );
    data.insert(
        "owner_id".to_string(),
        non_empty(call.properties.get("hubspot_owner_id"))
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    if let Some(duration_ms) = duration_ms(call.properties.get("hs_call_duration")) {
        data.insert("duration_ms".to_string(), Value::from(duration_ms));
    }
    data.insert(
        "to_number".to_string(),
        non_empty(call.properties.get("hs_call_to_number"))
            .and_then(|number| tail9(&number))
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    data.insert("deal_ids".to_string(), string_array(deal_ids));
    data.insert(
        "contact_deal_ids".to_string(),
        string_array(contact_deal_ids),
    );
    data
}

/// 履歴の 1 キーを時刻の昇順にする（同じ時刻は HubSpot の並びのまま）。
fn sorted_history<'a>(deal: &'a DealRecord, key: &str) -> Vec<&'a HistoryEntry> {
    let mut entries: Vec<&HistoryEntry> = deal
        .history
        .get(key)
        .map(|entries| entries.iter().collect())
        .unwrap_or_default();
    entries.sort_by_key(|entry| entry.at);
    entries
}

/// ステージの履歴 1 件のパイプラインを決める。
///
/// 1. そのステージ ID が `pipelines.json` のどれかのパイプラインにあれば、そのパイプライン。
/// 2. 無ければ（定義の消えたステージ）、`propertiesWithHistory.pipeline` のうち
///    時刻が「そのステージの時刻 + 5 秒」以前で最新の値。
/// 3. それも無ければ `unknown`。
fn resolve_pipeline(
    stage: &str,
    entered: DateTime<Utc>,
    stage_pipelines: &HashMap<String, String>,
    pipeline_history: Option<&Vec<HistoryEntry>>,
) -> String {
    if let Some(pipeline) = stage_pipelines.get(stage) {
        return pipeline.clone();
    }
    let limit = entered + Duration::seconds(PIPELINE_LOOKBACK_SECONDS);
    let mut best: Option<(DateTime<Utc>, usize, &str)> = None;
    for (index, entry) in pipeline_history
        .map(|entries| entries.as_slice())
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        if entry.at > limit {
            continue;
        }
        // 同じ時刻が 2 つあるときは、HubSpot の並び（新しい順）で前のものを新しいとみなす。
        let better = match best {
            None => true,
            Some((at, best_index, _)) => entry.at > at || (entry.at == at && index < best_index),
        };
        if better {
            let value = entry.value.as_deref().unwrap_or_default();
            best = Some((entry.at, index, value));
        }
    }
    match best {
        Some((_, _, value)) if !value.is_empty() => value.to_string(),
        _ => "unknown".to_string(),
    }
}

/// 取引の会社。主の会社（`typeId` 5）があればその会社、無ければ ID の数値がいちばん小さい会社。
fn pick_company(refs: Option<&Vec<ToRef>>) -> Option<String> {
    let refs = refs?;
    let all: Vec<&ToRef> = refs.iter().collect();
    let primaries: Vec<&ToRef> = refs.iter().filter(|to| to.primary).collect();
    let pool: &[&ToRef] = if primaries.is_empty() {
        &all
    } else {
        &primaries
    };
    pool.iter()
        .min_by(|a, b| id_key(&a.id).cmp(&id_key(&b.id)))
        .map(|to| to.id.clone())
}

/// 計上のパイプラインの取引か。
fn is_accounting(deal: &DealRecord, manifest: &Manifest) -> bool {
    deal.properties
        .get("pipeline")
        .and_then(Value::as_str)
        .is_some_and(|pipeline| manifest.accounting_pipelines.contains(pipeline))
}

/// `hs_call_duration` を整数にする。空・読めなければ `None`（キーを出さない）。
fn duration_ms(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(number)) => number.as_i64().filter(|ms| *ms >= 0),
        Some(Value::String(text)) => text.trim().parse::<i64>().ok().filter(|ms| *ms >= 0),
        _ => None,
    }
}

/// `source_updated_at`（`hs_lastmodifieddate`）。空・文字列でなければ出さない。
fn updated_of(properties: &Map<String, Value>) -> Option<&str> {
    properties
        .get("hs_lastmodifieddate")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// ID の数値の昇順のキー。数値でない ID は後ろに、文字列の順で並べる。
fn id_key(id: &str) -> (u8, u128, &str) {
    match id.parse::<u128>() {
        Ok(number) => (0, number, ""),
        Err(_) => (1, 0, id),
    }
}

fn sorted_ids(ids: HashSet<String>) -> Vec<String> {
    let mut ids: Vec<String> = ids.into_iter().collect();
    ids.sort_by(|a, b| id_key(a).cmp(&id_key(b)));
    ids
}

fn string_array(ids: HashSet<String>) -> Value {
    Value::Array(sorted_ids(ids).into_iter().map(Value::String).collect())
}

/// 値を文字列にする（null は `None`）。
fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// 文字列の値。空文字・null・文字列でなければ `None`。
fn non_empty(value: Option<&Value>) -> Option<String> {
    value.and_then(text_of).filter(|text| !text.is_empty())
}

/// `names` に上げた名前だけを読む（ほかのキーは読まない）。
fn pick(value: Option<&Value>, names: &[&str], file: &str, id: &str) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    let Some(value) = value else {
        return Ok(out);
    };
    if value.is_null() {
        return Ok(out);
    }
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("properties の形が違います（{file} / {id}）"))?;
    for name in names {
        if let Some(item) = object.get(*name) {
            out.insert((*name).to_string(), item.clone());
        }
    }
    Ok(out)
}

/// `manifest.json` の `extra_deal_properties`（RL44）。無い・null なら空。
///
/// 名前は HubSpot の内部名の形（英小文字・数字・`_` だけ、1〜100 文字）で、変換がもともと読む項目と
/// 重ならないもの。形が違えばエラー（名前の本文は出さない）。
fn extra_names(value: Option<&Value>) -> Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items = value.as_array().ok_or_else(|| {
        anyhow!("manifest.json の extra_deal_properties の形が違います（名前の配列）")
    })?;
    if items.len() > EXTRA_MAX {
        bail!("manifest.json の extra_deal_properties が多すぎます（{EXTRA_MAX} 個まで）");
    }
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let name = item
            .as_str()
            .filter(|name| is_property_name(name))
            .ok_or_else(|| {
                anyhow!("manifest.json の extra_deal_properties の名前の形が違います（英小文字・数字・_ だけ）")
            })?;
        if DEAL_OUT_PROPERTIES.contains(&name) || DEAL_READ_PROPERTIES.contains(&name) {
            bail!("manifest.json の extra_deal_properties に、もともと読む項目が入っています");
        }
        if !out.iter().any(|seen| seen == name) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

/// HubSpot の内部名の形（英小文字・数字・`_` だけ、1〜100 文字）か。
pub(crate) fn is_property_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn string_set(value: Option<&Value>) -> Option<HashSet<String>> {
    let items = value?.as_array()?;
    items
        .iter()
        .map(|item| item.as_str().map(str::to_string))
        .collect()
}

/// ID（文字列か数値）。
fn id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn parse_timestamp(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

// ---------------------------------------------------------------------------
// 書き出し
// ---------------------------------------------------------------------------

/// 行の外側（`source`・`object_type`・`external_id`・`source_updated_at`・`data`）。
fn envelope(
    object_type: &str,
    external_id: &str,
    source_updated_at: Option<&str>,
    data: Map<String, Value>,
) -> Value {
    let mut row = Map::new();
    row.insert("source".to_string(), Value::String("hubspot".to_string()));
    row.insert(
        "object_type".to_string(),
        Value::String(object_type.to_string()),
    );
    row.insert(
        "external_id".to_string(),
        Value::String(external_id.to_string()),
    );
    if let Some(updated) = source_updated_at {
        row.insert(
            "source_updated_at".to_string(),
            Value::String(updated.to_string()),
        );
    }
    row.insert("data".to_string(), Value::Object(data));
    Value::Object(row)
}

fn write_row(out: &mut dyn Write, row: &Value) -> Result<()> {
    serde_json::to_writer(&mut *out, row).map_err(|_| anyhow!("行を書き出せません"))?;
    out.write_all(b"\n")
        .map_err(|_| anyhow!("行を書き出せません"))?;
    Ok(())
}
