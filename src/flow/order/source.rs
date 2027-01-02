//! 組 4 の部品に渡す値の読み取り (読むだけ)。計上の取引は HubSpot、入金と請求は経理の入金突合のシート。
//!
//! - 計上の取引の項目名は HubSpot の項目の定義で確かめた (2026-12-30: 会社名・契約プラン・売上額・契約開始日・契約期間・契約満了日)。
//!   **計上月・請求書番号・支払期日・税区分の項目は無かった**ので、計上月はステージに入った日の月で代わりにし、ほかは空のまま渡す
//! - シートは見出しの名前で読む。見出しが無ければ、値を作らずに断る

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use serde_json::{json, Value};

use super::accounting_file::AccountingEntry;
use super::billing::{self, due_of, BillingSettings};
use super::first_check::DealValues;
use super::payments;
use super::read_form::{parse_amount, parse_date};
use super::Yen;
use crate::crm::talk_review::slack_bot::{SheetSource, Table};
use crate::flow::detect::parse_hubspot_time;
use crate::hubspot::{HubSpotClient, HubSpotError};

/// 計上のパイプライン
pub const PIPELINE: &str = "22417753";
/// 計上の取引で読む項目
pub const DEAL_PROPERTIES: [&str; 8] = [
    "company_name",
    "contract_plan",
    "sales_amount",
    "contract_start_date",
    "contract_period",
    "contract_expiration_date",
    "dealstage",
    "pipeline",
];
/// 1 回に読む取引の上限 (仮。200 件 × 10 ページ)
const MAX_PAGES: usize = 10;

type Props = BTreeMap<String, Option<String>>;

fn text(p: &Props, key: &str) -> Option<String> {
    p.get(key)
        .and_then(|v| v.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// 整数の円。小数の端数がある値は読まない (丸めて別の金額にしない)
fn yen(p: &Props, key: &str) -> Option<Yen> {
    let v: f64 = text(p, key)?.parse().ok()?;
    (v.is_finite() && v.fract() == 0.0 && v.abs() < 1e13).then_some(v as Yen)
}

fn day(p: &Props, key: &str) -> Option<NaiveDate> {
    text(p, key)
        .and_then(|v| parse_hubspot_time(&v))
        .map(|t| t.date_naive())
}

/// 1 次チェックで比べる取引の値
pub fn deal_values(p: &Props) -> DealValues {
    DealValues {
        company: text(p, "company_name"),
        plan: text(p, "contract_plan"),
        amount: yen(p, "sales_amount"),
        start: day(p, "contract_start_date"),
        months: yen(p, "contract_period").and_then(|m| u32::try_from(m).ok()),
        end: day(p, "contract_expiration_date"),
    }
}

/// 計上のパイプラインのステージ (ID, 表示名)
pub async fn stages(hs: &HubSpotClient) -> Result<Vec<(String, String)>, HubSpotError> {
    Ok(parse_stages(&hs.deal_pipelines().await?))
}

fn parse_stages(v: &Value) -> Vec<(String, String)> {
    let list = |v: &Value, k: &str| v[k].as_array().cloned().unwrap_or_default();
    list(v, "results")
        .iter()
        .filter(|p| p["id"].as_str() == Some(PIPELINE))
        .flat_map(|p| list(p, "stages"))
        .filter_map(|s| {
            Some((
                s["id"].as_str()?.to_string(),
                s["label"].as_str()?.trim().to_string(),
            ))
        })
        .collect()
}

/// 表示名が `name` のステージ。「計上済」「計上済み」のように終わりの「み」だけの違いは同じとみなす。
/// 1 つに決まらなければ None
pub fn stage_id(stages: &[(String, String)], name: &str) -> Option<String> {
    let norm = |s: &str| s.trim().trim_end_matches('み').to_string();
    let hit: Vec<&String> = stages
        .iter()
        .filter(|(_, l)| norm(l) == norm(name))
        .map(|(id, _)| id)
        .collect();
    match hit.as_slice() {
        [one] => Some((*one).clone()),
        _ => None,
    }
}

/// 計上の取引 1 件 (会計ソフトのファイルと請求書の下書きの材料)
#[derive(Debug, Clone, PartialEq)]
pub struct Booked {
    pub deal_id: String,
    pub company: String,
    pub plan: String,
    /// 金額が空・読めなければ None
    pub amount: Option<Yen>,
    /// 今のステージに入った日 (計上月の代わり)
    pub entered: Option<NaiveDate>,
    /// 今のステージ (ID)
    pub stage: String,
}

/// 読めた取引と、上限で読み切れなかったか
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BookedList {
    pub deals: Vec<Booked>,
    pub truncated: bool,
}

/// 今「計上待ち」「計上済み」にいる取引を全部読む (日付は、今のステージに入った日)
pub async fn booked_now(hs: &HubSpotClient, stages: &[String]) -> Result<BookedList, HubSpotError> {
    let mut out = BookedList::default();
    for stage in stages {
        let at = entered_prop(stage);
        search(hs, vec![eq("dealstage", stage)], &[&at], ById, &mut out).await?;
    }
    Ok(out)
}

/// その期間 (両端を含む) に**「計上済み」に入った**取引を読む。今「MF計上済み」に移っていても入る
/// (後から読み直しても、同じ期間なら同じ取引になる)
pub async fn entered_done_between(
    hs: &HubSpotClient,
    done: &str,
    mf: &str,
    range: (NaiveDate, NaiveDate),
) -> Result<BookedList, HubSpotError> {
    entered_done(hs, done, mf, range, ById).await
}

async fn entered_done(
    hs: &HubSpotClient,
    done: &str,
    mf: &str,
    range: (NaiveDate, NaiveDate),
    order: Order,
) -> Result<BookedList, HubSpotError> {
    let (done_at, mf_at) = (entered_prop(done), entered_prop(mf));
    let mut filters =
        vec![json!({"propertyName": "dealstage", "operator": "IN", "values": [done, mf]})];
    filters.extend(between(&done_at, range));
    let mut out = BookedList::default();
    search(hs, filters, &[&done_at, &mf_at], order, &mut out).await?;
    Ok(out)
}

/// その期間に計上した取引を読む。月は**「計上済み」に入った日**で決める
/// (翌月に「MF計上済み」へ移っても、計上した月から動かさない)。その日が空のときだけ「MF計上済み」に入った日を使う
pub async fn booked_between(
    hs: &HubSpotClient,
    done: &str,
    mf: &str,
    range: (NaiveDate, NaiveDate),
) -> Result<BookedList, HubSpotError> {
    booked(hs, done, mf, range, ById).await
}

/// [`booked_between`] と同じ。上限で読み切れないときは、新しい計上から残す
pub async fn booked_newest(
    hs: &HubSpotClient,
    done: &str,
    mf: &str,
    range: (NaiveDate, NaiveDate),
) -> Result<BookedList, HubSpotError> {
    let mut out = booked(hs, done, mf, range, NewestFirst).await?;
    // 同じ日時の取引がページの境目にあると、2 度返ることがある
    let mut seen = BTreeSet::new();
    out.deals.retain(|d| seen.insert(d.deal_id.clone()));
    Ok(out)
}

async fn booked(
    hs: &HubSpotClient,
    done: &str,
    mf: &str,
    range: (NaiveDate, NaiveDate),
    order: Order,
) -> Result<BookedList, HubSpotError> {
    let (done_at, mf_at) = (entered_prop(done), entered_prop(mf));
    let mut out = entered_done(hs, done, mf, range, order).await?;
    let mut filters = vec![
        eq("dealstage", mf),
        json!({"propertyName": done_at, "operator": "NOT_HAS_PROPERTY"}),
    ];
    filters.extend(between(&mf_at, range));
    search(hs, filters, &[&done_at, &mf_at], order, &mut out).await?;
    Ok(out)
}

/// 日時の項目が、その期間 (日本時間の日付、両端を含む) に入る条件
fn between(property: &str, (from, to): (NaiveDate, NaiveDate)) -> [Value; 2] {
    let ms = |d: NaiveDate| {
        d.and_hms_opt(0, 0, 0)
            .and_then(|t| t.and_local_timezone(crate::flow::detect::jst()).single())
            .map_or(0, |t| t.timestamp_millis())
    };
    let end = ms(to + chrono::Duration::days(1)) - 1;
    [
        json!({"propertyName": property, "operator": "GTE", "value": ms(from).to_string()}),
        json!({"propertyName": property, "operator": "LTE", "value": end.to_string()}),
    ]
}

fn entered_prop(stage: &str) -> String {
    format!("hs_v2_date_entered_{stage}")
}

fn eq(property: &str, value: &str) -> Value {
    json!({"propertyName": property, "operator": "EQ", "value": value})
}

/// 読む順番
#[derive(Clone, Copy)]
enum Order {
    /// 取引の番号の順
    ById,
    /// 期間で絞った日付の新しい順
    NewestFirst,
}
use Order::{ById, NewestFirst};

/// 計上のパイプラインの取引を読む。`dates` は計上した日とみなす項目 (先にあるものから、空でない日)
async fn search(
    hs: &HubSpotClient,
    mut filters: Vec<Value>,
    dates: &[&str],
    order: Order,
    out: &mut BookedList,
) -> Result<(), HubSpotError> {
    let sort = match order {
        ById => json!({"propertyName": "hs_object_id", "direction": "ASCENDING"}),
        NewestFirst => {
            let by = (dates.iter()).find(|d| {
                filters
                    .iter()
                    .any(|f| f["propertyName"] == **d && f["operator"] == "GTE")
            });
            json!({"propertyName": by.unwrap_or(&"hs_object_id"), "direction": "DESCENDING"})
        }
    };
    filters.push(eq("pipeline", PIPELINE));
    let mut props: Vec<&str> = DEAL_PROPERTIES.to_vec();
    props.extend(dates);
    let mut after: Option<String> = None;
    for page in 0.. {
        if page == MAX_PAGES {
            out.truncated = true;
            break;
        }
        let mut body = json!({
            "filterGroups": [{"filters": filters}],
            "properties": props,
            "sorts": [sort],
            "limit": 200,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let v = crate::flow::practice::exclude::rows(hs.search("deals", body).await?);
        for r in v["results"].as_array().into_iter().flatten() {
            let Some(id) = r["id"].as_str() else {
                continue;
            };
            let p: Props = r["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string)))
                .collect();
            out.deals.push(to_booked(id, &p, dates));
        }
        after = v["paging"]["next"]["after"].as_str().map(str::to_string);
        if after.is_none() {
            break;
        }
    }
    Ok(())
}

fn to_booked(id: &str, p: &Props, dates: &[&str]) -> Booked {
    Booked {
        deal_id: id.to_string(),
        company: text(p, "company_name").unwrap_or_default(),
        plan: text(p, "contract_plan").unwrap_or_default(),
        amount: yen(p, "sales_amount"),
        entered: dates.iter().find_map(|k| day(p, k)),
        stage: text(p, "dealstage").unwrap_or_default(),
    }
}

/// 番号の分かっている取引のうち、今「計上済み」「MF計上済み」にいるもの (取引, 取引のコンサル担当)。
/// ほかのステージへ移ったもの (キャンセルなど) は入らない
pub async fn booked_by_ids(
    hs: &HubSpotClient,
    done: &str,
    mf: &str,
    ids: &[String],
) -> Result<Vec<(Booked, String)>, HubSpotError> {
    let (done_at, mf_at) = (entered_prop(done), entered_prop(mf));
    let mut props = DEAL_PROPERTIES.to_vec();
    props.extend(["consultant", &done_at, &mf_at]);
    Ok(hs
        .batch_read("deals", ids, &props)
        .await?
        .into_iter()
        .map(|r| {
            let b = to_booked(&r.id, &r.properties, &[&done_at, &mf_at]);
            (b, text(&r.properties, "consultant").unwrap_or_default())
        })
        .filter(|(b, _)| b.stage == done || b.stage == mf)
        .collect())
}

/// 計上の取引の支払期日 (**仮**): 計上した月の月末に請求し、設定の決まり (翌月末) で数える。請求書の下書きと同じ
pub fn due_on(entered: NaiveDate, settings: &BillingSettings) -> NaiveDate {
    due_of(month_range(entered, 0).1, settings.due_rule)
}

/// 取引の今のステージの表示名 (取引 ID → 表示名)。見つからない取引・名前の分からないステージは入らない
pub async fn stage_names(
    hs: &HubSpotClient,
    ids: &[String],
) -> Result<BTreeMap<String, String>, HubSpotError> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let defs = hs.deal_pipelines().await?;
    let mut names: BTreeMap<(String, String), String> = BTreeMap::new();
    for p in defs["results"].as_array().into_iter().flatten() {
        for s in p["stages"].as_array().into_iter().flatten() {
            if let (Some(p), Some(id), Some(l)) =
                (p["id"].as_str(), s["id"].as_str(), s["label"].as_str())
            {
                names.insert((p.into(), id.into()), l.trim().into());
            }
        }
    }
    Ok(hs
        .batch_read("deals", ids, &["pipeline", "dealstage"])
        .await?
        .into_iter()
        .filter_map(|r| {
            let key = (
                text(&r.properties, "pipeline")?,
                text(&r.properties, "dealstage")?,
            );
            Some((r.id, names.get(&key)?.clone()))
        })
        .collect())
}

/// 回収前のステージか
pub fn is_waiting(stage: &str) -> bool {
    WAITING_STAGES.contains(&stage.trim())
}

/// 会計ソフトのファイルの材料。金額が読めない・入った日が読めない取引は、値を作らず理由を返す
pub fn accounting_entries(deals: &[Booked]) -> (Vec<AccountingEntry>, Vec<String>) {
    let mut skipped = Vec::new();
    let entries = deals
        .iter()
        .filter_map(|d| {
            let (Some(amount), Some(at)) = (d.amount, d.entered) else {
                skipped.push(missing(d));
                return None;
            };
            Some(AccountingEntry {
                deal_id: d.deal_id.clone(),
                company: d.company.clone(),
                amount,
                accounting_month: at.format("%Y-%m").to_string(),
                item: d.plan.clone(),
                ..Default::default()
            })
        })
        .collect();
    (entries, skipped)
}

/// 請求書の下書きの材料 (債権管理の 1 件 = 支払い 1 回分)。請求金額が読めないものは理由を返す
pub(crate) fn invoice_sources(
    list: &[crate::flow::receivables::Receivable],
) -> (Vec<billing::InvoiceSource>, Vec<String>) {
    let mut skipped = Vec::new();
    let sources = (list.iter())
        .filter_map(|r| {
            let (Some(amount), Some(billed)) = (r.amount, r.billed_on) else {
                skipped.push(format!(
                    "{}: 請求金額を読めません。出しませんでした",
                    r.company
                ));
                return None;
            };
            let times = match r.nth {
                Some(n) if n > 1 => format!("（{n} 回目）"),
                _ => String::new(),
            };
            Some(billing::InvoiceSource {
                deal_id: r.id.clone(),
                company: r.company.clone(),
                amount,
                tax_included: true,
                billing_month: billed.format("%Y-%m").to_string(),
                issue_on: Some(billed),
                due_on: r.due_on,
                invoice_no: r.invoice_no.clone(),
                item: (!r.plan.is_empty()).then(|| format!("{}{times}", r.plan)),
                ..Default::default()
            })
        })
        .collect();
    (sources, skipped)
}

fn missing(d: &Booked) -> String {
    let what = match (d.amount, d.entered) {
        (None, _) => "売上額が空か、円の整数ではありません",
        _ => "ステージに入った日が読めません",
    };
    format!("取引 {}: {what}。出しませんでした", d.deal_id)
}

// ---------------------------------------------------------------------------
// 入金突合のシート
// ---------------------------------------------------------------------------

/// シートの ID の環境変数。未設定なら読まない
pub const PAYMENTS_SHEET_ENV: &str = "FLOW_PAYMENTS_SHEET_ID";
const TAB_DEPOSITS: &str = "入金データ";
const TAB_LINES: &str = "入金明細(連携)";
const TAB_RECEIVABLES: &str = "HubSpot債権";
const TAB_RESULTS: &str = "突合結果";
/// 回収前のステージ (入金突合の GAS と同じ)。「請求書日付入力」は請求の前なので、未入金には数えない
const WAITING_STAGES: [&str; 2] = ["着金待ち", "未入金"];

/// シートから読んだ入金と請求
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaymentData {
    pub deposits: Vec<payments::Deposit>,
    pub receivables: Vec<payments::Receivable>,
    /// 読めなかった行など (人に見せる文)
    pub warnings: Vec<String>,
    /// 金額・日付が読めなかった入金がある (入金が無いとは言えない)
    pub unread_deposits: usize,
    /// 銀行の明細 (「入金明細(連携)」の全部の行) の最初の日と最後の日。明細が無ければ None。
    /// 「入金データ」は仕訳の済んだ入金だけなので、いつまで読めたかの根拠にしない
    pub range: Option<(NaiveDate, NaiveDate)>,
    /// 「HubSpot債権」の行の数 (ステージを問わない)。0 なら、請求を読めていない
    pub receivable_rows: usize,
    /// 突合結果で実行済みなので、未入金から外した請求の数
    pub settled: usize,
    /// その請求の取引 ID
    pub settled_ids: BTreeSet<String>,
}

/// 見出しの名前で値を引く表
struct Named {
    index: BTreeMap<String, usize>,
    rows: Vec<Vec<String>>,
}

impl Named {
    fn new(tab: &str, table: Table, need: &[&str]) -> Result<Self, String> {
        let mut index = BTreeMap::new();
        for (i, h) in table.0.iter().enumerate() {
            index.entry(h.trim().to_string()).or_insert(i);
        }
        let lost: Vec<&str> = need
            .iter()
            .copied()
            .filter(|n| !index.contains_key(*n))
            .collect();
        if !lost.is_empty() {
            return Err(format!(
                "経理のシートの「{tab}」に、見出し「{}」がありません",
                lost.join("」「")
            ));
        }
        Ok(Self {
            index,
            rows: table.1,
        })
    }
    fn get<'a>(&self, row: &'a [String], name: &str) -> &'a str {
        self.index
            .get(name)
            .and_then(|i| row.get(*i))
            .map_or("", |s| s.trim())
    }
}

fn some(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// 4 つのタブを読む
pub async fn read_payments(
    sheet: &dyn SheetSource,
    settings: &BillingSettings,
) -> Result<PaymentData, String> {
    let (a, b, c, d) = futures::join!(
        sheet.table(TAB_DEPOSITS),
        sheet.table(TAB_LINES),
        sheet.table(TAB_RECEIVABLES),
        sheet.table(TAB_RESULTS)
    );
    let ok = |tab: &str, r: anyhow::Result<Table>| {
        r.map_err(|e| {
            tracing::warn!(tab, error = %e, "flow: 経理のシートを読めませんでした");
            format!("経理のシートの「{tab}」を読めませんでした")
        })
    };
    payment_data(
        ok(TAB_DEPOSITS, a)?,
        ok(TAB_LINES, b)?,
        ok(TAB_RECEIVABLES, c)?,
        ok(TAB_RESULTS, d)?,
        settings,
    )
}

/// 表 4 つから、入金と請求の一覧を作る。
///
/// - 入金 = 「入金データ」 + 「入金明細(連携)」の仕訳前の行 (GAS と同じ)。「突合結果」で実行済みの入金は除く
/// - 請求 = 「HubSpot債権」の回収前の取引。期日の列は無いので、請求日から設定の決まりで数える
fn payment_data(
    deposits: Table,
    lines: Table,
    receivables: Table,
    results: Table,
    settings: &BillingSettings,
) -> Result<PaymentData, String> {
    let dep = Named::new(
        TAB_DEPOSITS,
        deposits,
        &["入金ID", "入金日", "入金額", "摘要(原文)"],
    )?;
    let line = Named::new(
        TAB_LINES,
        lines,
        &["明細ID", "取引日", "金額", "取引内容", "仕訳化ステータス"],
    )?;
    let rec = Named::new(
        TAB_RECEIVABLES,
        receivables,
        &["取引ID", "会社名", "請求金額", "請求日", "ステージ"],
    )?;
    let res = Named::new(
        TAB_RESULTS,
        results,
        &["入金ID", "確認ステータス", "HubSpot取引ID"],
    )?;
    let of_done = |name: &str| -> BTreeSet<&str> {
        res.rows
            .iter()
            .filter(|r| res.get(r, "確認ステータス") == "実行済")
            .map(|r| res.get(r, name))
            .filter(|id| !id.is_empty())
            .collect()
    };
    let done = of_done("入金ID");
    // 実行済みなのに「HubSpot債権」がまだ回収前のままのことがある (シートの同期が遅れる)。払った会社なので請求に入れない
    let done_deals = of_done("HubSpot取引ID");

    let mut out = PaymentData::default();
    let mut add = |id: String, date: &str, amount: &str, mut d: payments::Deposit| {
        if id.is_empty() {
            // 手で貼る表なので、ID だけ空のことがある。入金があったかもしれないので「読めない入金」に数える
            if [date, amount, d.memo.as_str()]
                .iter()
                .any(|v| !v.is_empty())
            {
                out.unread_deposits += 1;
            }
            return;
        }
        let on = parse_date(date);
        if done.contains(id.as_str()) {
            return;
        }
        match (on, parse_amount(amount)) {
            (Some(on), Some(v)) => {
                d.id = id;
                d.date = on;
                d.amount = v;
                out.deposits.push(d);
            }
            _ => out.unread_deposits += 1,
        }
    };
    for r in &dep.rows {
        let memo = dep.get(r, "摘要(原文)");
        let payer = match dep.get(r, "振込名(整形)") {
            "" => memo,
            p => p,
        };
        add(
            dep.get(r, "入金ID").to_string(),
            dep.get(r, "入金日"),
            dep.get(r, "入金額"),
            payments::Deposit {
                payer_name: payer.to_string(),
                memo: memo.to_string(),
                billing_code: some(dep.get(r, "請求先コード")),
                invoice_no: some(dep.get(r, "請求書番号")),
                ..Default::default()
            },
        );
    }
    for r in line
        .rows
        .iter()
        .filter(|r| line.get(r, "仕訳化ステータス") == "none")
    {
        let id = line.get(r, "明細ID");
        let memo = line.get(r, "取引内容");
        let payer = match line.get(r, "振込名(整形)") {
            "" => memo,
            p => p,
        };
        add(
            some(id).map(|i| format!("TX:{i}")).unwrap_or_default(),
            line.get(r, "取引日"),
            line.get(r, "金額"),
            payments::Deposit {
                payer_name: payer.to_string(),
                memo: memo.to_string(),
                billing_code: some(line.get(r, "請求先コード")),
                ..Default::default()
            },
        );
    }

    // いつまで読めたかは、仕訳の済み・前を問わず、銀行の明細の行だけで決める
    for on in line
        .rows
        .iter()
        .filter_map(|r| parse_date(line.get(r, "取引日")))
    {
        out.range = Some(out.range.map_or((on, on), |(a, b)| (a.min(on), b.max(on))));
    }

    out.receivable_rows = rec.rows.len();
    let mut unread = 0;
    for r in rec
        .rows
        .iter()
        .filter(|r| WAITING_STAGES.contains(&rec.get(r, "ステージ")))
    {
        let id = rec.get(r, "取引ID");
        if done_deals.contains(id) {
            out.settled += 1;
            out.settled_ids.insert(id.to_string());
            continue;
        }
        let (Some(amount), Some(billed), false) = (
            parse_amount(rec.get(r, "請求金額")),
            parse_date(rec.get(r, "請求日")),
            id.is_empty(),
        ) else {
            unread += 1;
            continue;
        };
        out.receivables.push(payments::Receivable {
            deal_id: id.to_string(),
            company: rec.get(r, "会社名").to_string(),
            company_kana: some(rec.get(r, "会社名カナ")),
            amount,
            paid: 0,
            invoice_no: some(rec.get(r, "請求書番号")),
            billing_code: some(rec.get(r, "請求先コード")),
            billing_month: Some(billed.format("%Y-%m").to_string()),
            due_on: Some(due_of(billed, settings.due_rule)),
            issued_on: Some(billed),
        });
    }
    if out.settled > 0 {
        out.warnings.push(format!(
            "突合結果で「実行済」の請求 {} 件は、一部だけの入金でも一覧に出していません",
            out.settled
        ));
    }
    if out.unread_deposits > 0 {
        out.warnings.push(format!(
            "ID・日付・金額のどれかを読めない入金が {} 件あります",
            out.unread_deposits
        ));
    }
    if unread > 0 {
        out.warnings.push(format!(
            "請求日か請求金額を読めない請求が {unread} 件あります（未入金の一覧に出していません）"
        ));
    }
    Ok(out)
}

/// 照らした結果の未入金を、未入金の知らせの形にする
pub fn receivables_of(unpaid: &[payments::Unpaid]) -> Vec<billing::Receivable> {
    unpaid
        .iter()
        .filter_map(|u| {
            Some(billing::Receivable {
                deal_id: u.deal_id.clone(),
                company: u.company.clone(),
                contact_name: None,
                invoice_no: u.invoice_no.clone(),
                amount: u.amount,
                paid: u.paid,
                due_on: u.due_on?,
                billing_month: u.billing_month.clone().unwrap_or_default(),
            })
        })
        .collect()
}

/// 1 か月の初めの日と終わりの日 (`at` の月の `back` か月前)
pub fn month_range(at: NaiveDate, back: u32) -> (NaiveDate, NaiveDate) {
    use chrono::{Datelike, Months};
    let from = at.with_day(1).unwrap_or(at) - Months::new(back);
    (from, from + Months::new(1) - chrono::Duration::days(1))
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
