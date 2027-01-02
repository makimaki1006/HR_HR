//! 入金が済んだかを、HubSpot の「債権管理」パイプラインから読む (D196・D199)。読むだけ。
//!
//! 計上の取引が「計上済み」に入ると、HubSpot のワークフローが**支払いの回ごとに** 1 件の取引 (ここでは債権) を作り、
//! 計上の取引に関連を付ける。人が「請求書日付入力 → 着金待ち → 着金済み / 未入金」へ動かす。
//!
//! - 支払期日は「入金日①〜⑫」のうち、名前の「分割②」と同じ番号のもの
//! - 着金した日の項目は無い。「着金済み」にいるかだけを見る
//! - 「入金予定日」は、CS がお客様から聞いた支払いの約束日
//!
//! | 債権のステージ | 出す行 |
//! |---|---|
//! | 未入金 | 業務管理部にはすぐ、CS には 3 営業日後から、1 件ずつ (J16e)。月末にまとめて入り、すぐ着金済みへ移るものも多いため (D206) |
//! | 着金待ち・口振着金待ちのまま期日を過ぎた | 3 営業日後から、業務管理部へ件数で 1 行 (J16f)。まだ未入金と決まっていないので CS には出さない |
//! | 請求の前のまま期日を過ぎた・期日が空 | 経理の「入金の確かめと未入金」(J16d) の下書き (請求の前で期日が空の分は件数だけ) |
//! | 着金済み・回収不能・返金・キャンセル・請求無し | 出さない |

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde_json::{json, Value};

use super::detect::{parse_hubspot_time, BusinessCalendar, FlowRecord};
use super::hand::{is_overdue, overdue_rows_with};
use super::order::billing::{effective_due_on, yen_text, BillingSettings};
use super::order::source::stage_id;
use super::order::Yen;
use super::read::{pipeline_defs, ReadStats};
use super::records::{FlowRecordValue, NOT_PAID, PAID, PAYMENT_CHECK};
use super::rules::{Pipelines, RecordSource};
use super::worker::Owners;
use crate::hubspot::{HubSpotClient, HubSpotError};

/// 債権管理のパイプライン
pub(crate) const PIPELINE: &str = "21755268";
/// 分割の回の上限 (項目が ①〜⑫)
const TIMES: usize = 12;
/// 1 回の読み取りの上限 (200 件ずつ。仮)
const MAX_PAGES: usize = 10;
/// 読み直す間隔 (仮)
const READ_EVERY: chrono::Duration = chrono::Duration::minutes(60);
/// 読めないとき、前に読めた分を出し続ける時間 (仮)。過ぎたら、シートと人の印の行に戻す
const KEEP: chrono::Duration = chrono::Duration::hours(24);
/// 「未入金」に入ってから、CS に知らせるまでの営業日 (D206)
const CS_AFTER: u32 = 3;

/// 債権が今どこにいるか
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// 請求の前 (請求書日付入力・請求書発行・請求書発送)
    Before,
    /// 着金待ち・口振着金待ち
    Waiting,
    /// 未入金
    Unpaid,
    /// 着金済み
    Paid,
    /// 回収不能・返金済・キャンセル発生・一括請求_請求無しなど
    Other,
}

/// ステージの ID → (種類, 表示名)
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Stages(HashMap<String, (Kind, String)>);

impl Stages {
    /// 要るステージ (着金待ち・未入金・着金済み) のどれかが 1 つに決まらなければ None (読み違えたまま出さない)
    pub(crate) fn of(p: &Pipelines) -> Option<Self> {
        let d = p.deals.iter().find(|d| d.id == PIPELINE)?;
        let mut m: HashMap<String, (Kind, String)> = (d.stages.iter())
            .map(|(id, label)| (id.clone(), (Kind::Other, label.trim().to_string())))
            .collect();
        for (name, kind, must) in [
            ("請求書日付入力", Kind::Before, false),
            ("請求書発行", Kind::Before, false),
            ("請求書発送", Kind::Before, false),
            ("着金待ち", Kind::Waiting, true),
            ("口振着金待ち", Kind::Waiting, false),
            ("未入金", Kind::Unpaid, true),
            ("着金済み", Kind::Paid, true),
        ] {
            match stage_id(&d.stages, name) {
                Some(id) => {
                    m.entry(id).and_modify(|x| x.0 = kind);
                }
                None if must => return None,
                None => {}
            }
        }
        Some(Self(m))
    }

    fn ids(&self, kinds: &[Kind]) -> Vec<String> {
        let ids: BTreeSet<&String> = (self.0.iter())
            .filter(|(_, (k, _))| kinds.contains(k))
            .map(|(id, _)| id)
            .collect();
        ids.into_iter().cloned().collect()
    }

    fn label(&self, stage: &str) -> String {
        (self.0.get(stage)).map_or("名前の分からないステージ".into(), |(_, l)| {
            l.clone()
        })
    }

    fn kind(&self, stage: &str) -> Kind {
        self.0.get(stage).map_or(Kind::Other, |(k, _)| *k)
    }
}

/// 請求書をもう送ったか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sent {
    /// まだ送っていない
    No,
    /// 送ったか分からない
    Unsure,
    /// 送った・入金済み
    Yes,
}

/// 債権 1 件 (支払い 1 回分)
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Receivable {
    pub(crate) id: String,
    pub(crate) company: String,
    pub(crate) kind: Kind,
    /// 今のステージの名前 (人に見せる)
    pub(crate) stage: String,
    pub(crate) plan: String,
    /// 何回目の支払いか (名前から。読めなければ None)
    pub(crate) nth: Option<usize>,
    /// 請求金額 (税込、1 回分)
    pub(crate) amount: Option<Yen>,
    pub(crate) invoice_no: Option<String>,
    /// 請求日
    pub(crate) billed_on: Option<NaiveDate>,
    /// 支払期日
    pub(crate) due_on: Option<NaiveDate>,
    /// CS が聞いた支払いの約束日
    pub(crate) promised_on: Option<NaiveDate>,
    /// 「未入金」に入った日 (「未入金」にいるときだけ)
    pub(crate) unpaid_on: Option<NaiveDate>,
    /// 入金日①〜⑫のどれかが入っているか
    dated: bool,
    consultant: String,
}

impl Receivable {
    /// 請求書をもう送ったか。発送のステージと、番号 (ふつうは請求書を出した後に入る) が入っている請求の前のものは、
    /// 言い切れないので「分からない」にする
    pub(crate) fn sent(&self) -> Sent {
        match self.kind {
            Kind::Before if self.stage == "請求書発送" || self.invoice_no.is_some() => {
                Sent::Unsure
            }
            Kind::Before => Sent::No,
            Kind::Waiting | Kind::Unpaid | Kind::Paid => Sent::Yes,
            Kind::Other => Sent::Unsure,
        }
    }

    /// 約束日が先なら、その日
    pub(crate) fn waits_until(&self, today: NaiveDate) -> Option<NaiveDate> {
        self.promised_on.filter(|d| *d >= today)
    }

    pub(crate) fn amount_text(&self) -> String {
        self.amount.map_or("金額は読めません".into(), |a| {
            format!("{} 円", yen_text(a))
        })
    }

    fn times_text(&self) -> String {
        match self.nth {
            Some(n) if n > 1 => format!("・{n} 回目の支払い"),
            _ => String::new(),
        }
    }

    /// 期日と約束日の文 (額は入れない。CS の行にも出るため)
    fn due_text(&self, today: NaiveDate) -> String {
        let due = self.due_on.map_or("HubSpot に入っていません".into(), |d| {
            d.format("%Y/%m/%d").to_string()
        });
        let promise = match self.promised_on {
            Some(d) if d >= today => format!("・約束日 {} まで待つ", d.format("%m/%d")),
            Some(d) => format!("・約束日 {} を過ぎています", d.format("%m/%d")),
            None => String::new(),
        };
        format!("{due}{}{promise}", self.times_text())
    }

    /// 一覧の 1 行 (会社・額・期日)
    pub(crate) fn line(&self) -> String {
        format!(
            "{}　{}　期日 {}{}",
            self.company,
            self.amount_text(),
            self.due_on
                .map_or("（入っていません）".into(), |d| d.to_string()),
            self.times_text()
        )
    }
}

fn names(prefix: &str) -> impl Iterator<Item = String> + '_ {
    (1..=TIMES).map(move |n| format!("{prefix}_{n}"))
}

fn properties(stages: &Stages) -> Vec<String> {
    let mut p: Vec<String> = [
        "dealname",
        "company_name",
        "pipeline",
        "dealstage",
        "billing_amount",
        "seikyuushobangou",
        "planned_deposit_date",
        "consultant",
        "contract_plan",
    ]
    .map(String::from)
    .into();
    p.extend(names("nyuukin"));
    p.extend(names("claim_day"));
    p.extend((stages.ids(&[Kind::Unpaid]).iter()).map(|s| format!("hs_v2_date_entered_{s}")));
    p
}

/// 名前の「分割②」の番号
fn nth_of(name: &str) -> Option<usize> {
    let c = name.split("分割").nth(1)?.chars().next()?;
    "①②③④⑤⑥⑦⑧⑨⑩⑪⑫".chars().position(|x| x == c).map(|i| i + 1)
}

fn parse(id: &str, get: impl Fn(&str) -> Option<String>, stages: &Stages) -> Option<Receivable> {
    let text = |k: &str| {
        get(k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    if text("pipeline").as_deref() != Some(PIPELINE) {
        return None;
    }
    let day = |k: &str| Some(parse_hubspot_time(&text(k)?)?.date_naive());
    let name = text("dealname").unwrap_or_default();
    let nth = nth_of(&name);
    // 名前の回の項目。回が読めないときだけ、1 つしか入っていなければそれを使う (ほかの回の日を借りない)
    let of_time = |prefix: &str| match nth {
        Some(n) => day(&format!("{prefix}_{n}")),
        None => {
            let all: Vec<NaiveDate> = names(prefix).filter_map(|k| day(&k)).collect();
            (all.len() == 1).then(|| all[0])
        }
    };
    let stage = text("dealstage").unwrap_or_default();
    let kind = stages.kind(&stage);
    let amount = text("billing_amount")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && v.fract() == 0.0 && v.abs() < 1e13)
        .map(|v| v as Yen);
    Some(Receivable {
        id: id.into(),
        company: text("company_name").unwrap_or_else(|| format!("取引 {id}")),
        kind,
        stage: stages.label(&stage),
        plan: text("contract_plan").unwrap_or_default(),
        nth,
        amount,
        invoice_no: text("seikyuushobangou"),
        billed_on: of_time("claim_day"),
        due_on: of_time("nyuukin"),
        promised_on: day("planned_deposit_date"),
        unpaid_on: (kind == Kind::Unpaid)
            .then(|| day(&format!("hs_v2_date_entered_{stage}")))
            .flatten(),
        dated: names("nyuukin").any(|k| day(&k).is_some()),
        consultant: text("consultant").unwrap_or_default(),
    })
}

/// `groups` のどれかに合う債権を全部読む。上限で読み切れなければ true
async fn search(
    client: &HubSpotClient,
    stages: &Stages,
    groups: Vec<Value>,
    stats: &mut ReadStats,
) -> Result<(Vec<Receivable>, bool), HubSpotError> {
    let mut out = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut body = json!({
            "filterGroups": groups,
            "properties": properties(stages),
            "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
            "limit": 200,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        stats.searches += 1;
        let v = client.search("deals", body).await?;
        let rows = v["results"].as_array().ok_or_else(|| {
            HubSpotError::Decode("債権の検索の応答に results がありません".into())
        })?;
        out.extend(rows.iter().filter_map(|r| {
            let get = |k: &str| r["properties"][k].as_str().map(String::from);
            parse(r["id"].as_str()?, get, stages)
        }));
        after = v["paging"]["next"]["after"].as_str().map(String::from);
        if after.is_none() {
            return Ok((out, false));
        }
    }
    Ok((out, true))
}

/// ステージの定義を読む (下書き用)。要るステージが決まらなければ None
pub(crate) async fn stages(client: &HubSpotClient) -> Result<Option<Stages>, HubSpotError> {
    Ok(Stages::of(&Pipelines {
        deals: pipeline_defs(&client.deal_pipelines().await?)?,
        applicants: vec![],
    }))
}

/// 今「着金待ち」「口振着金待ち」「未入金」にいる債権
pub(crate) async fn open(
    client: &HubSpotClient,
    stages: &Stages,
    stats: &mut ReadStats,
) -> Result<(Vec<Receivable>, bool), HubSpotError> {
    let ids = stages.ids(&[Kind::Waiting, Kind::Unpaid]);
    let group =
        json!({"filters": [{"propertyName": "dealstage", "operator": "IN", "values": ids}]});
    search(client, stages, vec![group], stats).await
}

/// どの日付で見るか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum By {
    /// 請求日
    Billed,
    /// 支払期日
    Due,
}

/// 請求の前のステージのままで、`by` の日が `until` 以前の債権 (古い順)
pub(crate) async fn before_billing(
    client: &HubSpotClient,
    stages: &Stages,
    by: By,
    until: NaiveDate,
) -> Result<(Vec<Receivable>, bool), HubSpotError> {
    dated(client, stages, &[Kind::Before], by, None, until).await
}

/// 請求日が `from` から `to` まで (両端を含む) の請求の全部。キャンセル・請求無し・回収不能は入らない
pub(crate) async fn billed_between(
    client: &HubSpotClient,
    stages: &Stages,
    (from, to): (NaiveDate, NaiveDate),
) -> Result<(Vec<Receivable>, bool), HubSpotError> {
    let kinds = [Kind::Before, Kind::Waiting, Kind::Unpaid, Kind::Paid];
    dated(client, stages, &kinds, By::Billed, Some(from), to).await
}

/// `from` から後に「着金済み」に入った債権
pub(crate) async fn paid_since(
    client: &HubSpotClient,
    stages: &Stages,
    from: NaiveDate,
) -> Result<(Vec<Receivable>, bool), HubSpotError> {
    let ms = (from.and_hms_opt(0, 0, 0))
        .and_then(|t| t.and_local_timezone(super::detect::jst()).single())
        .map_or(0, |t| t.timestamp_millis());
    let groups = (stages.ids(&[Kind::Paid]).iter())
        .map(|s| {
            json!({"filters": [
                {"propertyName": "dealstage", "operator": "EQ", "value": s},
                {"propertyName": format!("hs_v2_date_entered_{s}"), "operator": "GTE", "value": ms.to_string()},
            ]})
        })
        .collect();
    search(client, stages, groups, &mut ReadStats::default()).await
}

/// 計上の取引 `ids` の債権の中身。債権の無い取引は空の一覧
pub(crate) async fn bills_of(
    client: &HubSpotClient,
    stages: &Stages,
    ids: &[String],
) -> Result<HashMap<String, Vec<Receivable>>, HubSpotError> {
    let linked = client
        .batch_association_ids_complete("deals", "deals", ids)
        .await?;
    let all: BTreeSet<String> = linked.values().flatten().cloned().collect();
    let rows = by_ids(client, stages, &all.into_iter().collect::<Vec<_>>()).await?;
    let rows: HashMap<&str, &Receivable> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    Ok(ids
        .iter()
        .map(|id| {
            let to = linked.get(id).into_iter().flatten();
            let of = to.filter_map(|t| rows.get(t.as_str()).map(|r| (*r).clone()));
            (id.clone(), of.collect())
        })
        .collect())
}

/// `by` の日が `from` (無ければいつからでも) から `until` までの債権 (古い順)
async fn dated(
    client: &HubSpotClient,
    stages: &Stages,
    kinds: &[Kind],
    by: By,
    from: Option<NaiveDate>,
    until: NaiveDate,
) -> Result<(Vec<Receivable>, bool), HubSpotError> {
    let ids = stages.ids(kinds);
    if ids.is_empty() {
        return Ok((vec![], false));
    }
    let prefix = match by {
        By::Billed => "claim_day",
        By::Due => "nyuukin",
    };
    // 日付型の項目は UTC 0 時のミリ秒で比べる
    let ms = |d: NaiveDate| {
        d.and_hms_opt(0, 0, 0)
            .map_or(0, |t| t.and_utc().timestamp_millis())
            .to_string()
    };
    let all: Vec<Value> = names(prefix)
        .map(|p| {
            let mut filters = vec![
                json!({"propertyName": "dealstage", "operator": "IN", "values": ids}),
                json!({"propertyName": p, "operator": "LTE", "value": ms(until)}),
            ];
            if let Some(from) = from {
                filters.push(json!({"propertyName": p, "operator": "GTE", "value": ms(from)}));
            }
            json!({ "filters": filters })
        })
        .collect();
    let (mut out, mut cut, mut stats) = (Vec::new(), false, ReadStats::default());
    // 条件のまとまりは 1 回に 5 つまで
    for groups in all.chunks(5) {
        let (r, c) = search(client, stages, groups.to_vec(), &mut stats).await?;
        out.extend(r);
        cut |= c;
    }
    let on = |r: &Receivable| match by {
        By::Billed => r.billed_on,
        By::Due => r.due_on,
    };
    let mut seen = HashSet::new();
    let fits = |d: NaiveDate| d <= until && from.is_none_or(|f| d >= f);
    out.retain(|r| on(r).is_some_and(fits) && seen.insert(r.id.clone()));
    out.sort_by_key(|r| (on(r), r.company.clone(), r.id.clone()));
    Ok((out, cut))
}

/// 請求の前のステージのままで、入金日がどれも入っていない債権の数。上限で読み切れなければ true
pub(crate) async fn before_undated(
    client: &HubSpotClient,
    stages: &Stages,
) -> Result<(usize, bool), HubSpotError> {
    let ids = stages.ids(&[Kind::Before]);
    if ids.is_empty() {
        return Ok((0, false));
    }
    // 条件は 1 まとまり 6 つまでなので、5 回分だけ検索で絞り、残りの回は読んでから見る
    let mut filters = vec![json!({"propertyName": "dealstage", "operator": "IN", "values": ids})];
    filters.extend(
        (names("nyuukin").take(5))
            .map(|p| json!({"propertyName": p, "operator": "NOT_HAS_PROPERTY"})),
    );
    let groups = vec![json!({ "filters": filters })];
    let (list, cut) = search(client, stages, groups, &mut ReadStats::default()).await?;
    Ok((list.iter().filter(|r| !r.dated).count(), cut))
}

/// 番号の分かっている取引のうち、債権のもの
pub(crate) async fn by_ids(
    client: &HubSpotClient,
    stages: &Stages,
    ids: &[String],
) -> Result<Vec<Receivable>, HubSpotError> {
    let props = properties(stages);
    let props: Vec<&str> = props.iter().map(String::as_str).collect();
    Ok(client
        .batch_read("deals", ids, &props)
        .await?
        .into_iter()
        .filter_map(|r| parse(&r.id, |k| r.properties.get(k).cloned().flatten(), stages))
        .collect())
}

/// 計上の取引に付いた債権 1 件
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Linked {
    pub(crate) id: String,
    pub(crate) kind: Kind,
    /// 今のステージの名前 (人に見せる)
    pub(crate) stage: String,
}

/// 計上の取引 → その債権
pub(crate) type OfBooking = HashMap<String, Vec<Linked>>;

/// 計上の取引 `ids` の債権の全部。債権の無い取引は空の一覧
pub(crate) async fn of_bookings(
    client: &HubSpotClient,
    stages: &Stages,
    ids: &[String],
    stats: &mut ReadStats,
) -> Result<OfBooking, HubSpotError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    stats.other_calls += ids.len().div_ceil(500) as u32;
    let linked = client
        .batch_association_ids_complete("deals", "deals", ids)
        .await?;
    let all: BTreeSet<String> = linked.values().flatten().cloned().collect();
    let kinds = kinds(client, stages, &all.into_iter().collect::<Vec<_>>(), stats).await?;
    Ok(linked
        .into_iter()
        .map(|(id, to)| {
            let of = (to.iter()).filter_map(|t| kinds.get(t).cloned()).collect();
            (id, of)
        })
        .collect())
}

/// 取引 → 債権ならその中身
async fn kinds(
    client: &HubSpotClient,
    stages: &Stages,
    ids: &[String],
    stats: &mut ReadStats,
) -> Result<HashMap<String, Linked>, HubSpotError> {
    stats.other_calls += ids.len().div_ceil(100) as u32;
    let rows = client
        .batch_read("deals", ids, &["pipeline", "dealstage"])
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let v = |k: &str| r.properties.get(k).cloned().flatten().unwrap_or_default();
            if v("pipeline") != PIPELINE {
                return None;
            }
            let stage = v("dealstage");
            let of = Linked {
                id: r.id.clone(),
                kind: stages.kind(&stage),
                stage: stages.label(&stage),
            };
            Some((r.id, of))
        })
        .collect())
}

/// 計上の取引 `ids` のうち、債権が 1 件でもあるもの。
/// 分割の回の数だけ債権があるので全部は読まず、1 件見つかった取引はそこで終える
pub(crate) async fn with_any(
    client: &HubSpotClient,
    stages: &Stages,
    ids: &[String],
) -> Result<HashSet<String>, HubSpotError> {
    let mut left: Vec<(String, Vec<String>)> = client
        .batch_association_ids_complete("deals", "deals", ids)
        .await?
        .into_iter()
        .collect();
    // 債権は計上の後にできるので、番号の大きいものから見る
    for (_, to) in &mut left {
        to.sort_by_key(|t| t.parse::<u64>().unwrap_or(0));
    }
    let (mut found, mut stats) = (HashSet::new(), ReadStats::default());
    loop {
        left.retain(|(id, to)| !to.is_empty() && !found.contains(id));
        if left.is_empty() {
            return Ok(found);
        }
        let turn: Vec<(String, String)> = (left.iter_mut())
            .filter_map(|(id, to)| Some((id.clone(), to.pop()?)))
            .collect();
        let ask: BTreeSet<String> = turn.iter().map(|(_, t)| t.clone()).collect();
        let hit = kinds(
            client,
            stages,
            &ask.into_iter().collect::<Vec<_>>(),
            &mut stats,
        )
        .await?;
        found.extend(
            (turn.into_iter())
                .filter(|(_, t)| hit.contains_key(t))
                .map(|(id, _)| id),
        );
    }
}

/// 経理の印と、HubSpot の債権の食い違い (人に見せる文)。食い違わなければ None。
/// 「まだ入っていない」の請求は、未入金か着金待ちの債権が 1 件も無ければ食い違い
/// (着金済み・回収不能・返金済・キャンセル・請求無し・請求の前。どの行にも出なくなるため)
pub(crate) fn conflict(mark: &str, of: &[Linked]) -> Option<String> {
    let any = |k: Kind| of.iter().any(|x| x.kind == k);
    let said = |s: &str| Some(format!("HubSpot の債権管理は「{s}」"));
    match mark {
        PAID if any(Kind::Unpaid) => said("未入金"),
        NOT_PAID if !of.is_empty() && !any(Kind::Unpaid) && !any(Kind::Waiting) => {
            let stages: BTreeSet<&str> = of.iter().map(|x| x.stage.as_str()).collect();
            said(&stages.into_iter().collect::<Vec<_>>().join("」「"))
        }
        _ => None,
    }
}

/// 周回が読んだ債権
#[derive(Debug, Clone, Default)]
pub(crate) struct Read {
    pub(crate) open: Vec<Receivable>,
    pub(crate) truncated: bool,
}

/// 周回が持つ、債権の読み取りの控え
#[derive(Default)]
pub(crate) struct Held {
    read: Option<(DateTime<FixedOffset>, Read)>,
    /// 印のある計上の取引の債権と、それを読んだ時刻
    marked: Option<(DateTime<FixedOffset>, OfBooking)>,
}

impl Held {
    /// 間隔が来ていれば読み直す。`Err` は (人に見せる理由, HubSpot を読めなかったか) (前に読めた分は残す)
    pub(crate) async fn refresh(
        &mut self,
        client: &HubSpotClient,
        pipelines: Option<&Pipelines>,
        now: DateTime<FixedOffset>,
        force: bool,
        stats: &mut ReadStats,
    ) -> Result<(), (String, bool)> {
        const UNREAD: &str = "HubSpot の債権管理を読めませんでした";
        let slack = chrono::Duration::seconds(30);
        if !force && (self.read.as_ref()).is_some_and(|(at, _)| now - *at + slack < READ_EVERY) {
            return Ok(());
        }
        let Some(p) = pipelines else {
            return Err((UNREAD.into(), true));
        };
        let Some(stages) = Stages::of(p) else {
            return Err((
                "HubSpot の「債権管理」に、着金待ち・未入金・着金済みのステージが見つかりません"
                    .into(),
                false,
            ));
        };
        match open(client, &stages, stats).await {
            Ok((open, truncated)) => {
                self.read = Some((now, Read { open, truncated }));
                Ok(())
            }
            Err(e) => {
                tracing::warn!(
                    error_kind = e.error_kind(),
                    "flow: 債権管理を読めませんでした"
                );
                Err((UNREAD.into(), true))
            }
        }
    }

    /// 使ってよい控え (読んだ時刻つき)
    pub(crate) fn usable(
        &self,
        now: DateTime<FixedOffset>,
    ) -> Option<&(DateTime<FixedOffset>, Read)> {
        self.read.as_ref().filter(|(at, _)| now - *at < KEEP)
    }

    /// 印のある計上の取引の債権。債権を読み直したか、印の付いた取引が増えたときだけ読む。
    /// 読めなければ前の分を返し、2 つ目を false にする
    pub(crate) async fn marked(
        &mut self,
        client: &HubSpotClient,
        pipelines: Option<&Pipelines>,
        own: &[FlowRecordValue],
        stats: &mut ReadStats,
    ) -> (OfBooking, bool) {
        let ids: BTreeSet<String> = (own.iter())
            .filter(|v| v.kind == PAYMENT_CHECK)
            .map(|v| v.deal_id.clone())
            .collect();
        let read_at = self.read.as_ref().map(|(at, _)| *at);
        let fresh = self
            .marked
            .as_ref()
            .is_some_and(|(at, m)| Some(*at) == read_at && ids.iter().all(|id| m.contains_key(id)));
        let mut ok = true;
        if !fresh {
            let ids: Vec<String> = ids.into_iter().collect();
            let got = match pipelines.and_then(Stages::of) {
                Some(s) => of_bookings(client, &s, &ids, stats).await.ok(),
                None => None,
            };
            match (got, read_at) {
                (Some(m), Some(at)) => self.marked = Some((at, m)),
                _ => ok = false,
            }
        }
        let m = self.marked.as_ref().map(|(_, m)| m.clone());
        (m.unwrap_or_default(), ok)
    }
}

/// 行にする前の、周りの値
pub(crate) struct Around<'a> {
    pub(crate) today: NaiveDate,
    pub(crate) cal: &'a BusinessCalendar,
    pub(crate) settings: &'a BillingSettings,
    pub(crate) owners: &'a Owners,
    /// 経理の印 (HR_HR の記録)
    pub(crate) own: &'a [FlowRecordValue],
    /// 印のある計上の取引の債権
    pub(crate) marked: &'a OfBooking,
}

/// 「未入金」の債権の行 (業務管理部にはすぐ、CS には [`CS_AFTER`] 営業日後から) と、注意。
/// 「着金待ち」のままでも、経理が計上の取引に「まだ入っていない」と入れてあり、期日を過ぎた分は出す
pub(crate) fn unpaid_rows(read: &Read, a: &Around) -> (Vec<FlowRecord>, Vec<String>) {
    // 経理が「確かめた」とした計上の取引の債権
    let of_mark = |value: &str| -> HashSet<&str> {
        (a.own.iter())
            .filter(|v| v.kind == PAYMENT_CHECK && v.value == value)
            .flat_map(|v| a.marked.get(&v.deal_id).into_iter().flatten())
            .map(|x| x.id.as_str())
            .collect()
    };
    let (paid, not_paid) = (of_mark(PAID), of_mark(NOT_PAID));
    let late = |r: &Receivable| {
        (r.due_on).filter(|d| {
            not_paid.contains(r.id.as_str()) && is_overdue(*d, a.today, a.cal, a.settings)
        })
    };
    let (mut rows, mut no_cs) = (Vec::new(), 0);
    for r in &read.open {
        let (clash, start, cs_start) = match (r.kind, late(r)) {
            (Kind::Unpaid, _) => {
                // 「未入金」に入ったらすぐ出す。行は始まりの翌営業日から出て、その日が期限なので、入った日の前の営業日から始める
                let entered = r.unpaid_on.unwrap_or(a.today).min(a.today);
                let clash = if paid.contains(r.id.as_str()) {
                    "（食い違い: HubSpot は「未入金」、経理の印は「確かめた」）"
                } else {
                    ""
                };
                let cs_day = a.cal.add(entered, CS_AFTER);
                (clash, a.cal.sub(entered, 1), a.cal.sub(cs_day, 1))
            }
            (Kind::Waiting, Some(due)) => (
                "（HubSpot は「着金待ち」のまま、経理の印は「まだ入っていない」）",
                due,
                due,
            ),
            _ => continue,
        };
        let head = format!("{}（入金の期日 {}）{clash}", r.company, r.due_text(a.today));
        let cs = Some(r.consultant.as_str())
            .filter(|c| (a.owners.get(*c)).is_some_and(|o| o.active && !o.email.trim().is_empty()));
        no_cs += usize::from(cs.is_none());
        rows.extend(overdue_rows_with(
            &r.id,
            &head,
            start,
            a.today,
            cs.map(|cs| (cs, cs_start)),
        ));
    }
    let mut notes = Vec::new();
    if no_cs > 0 {
        notes.push(format!(
            "CS の担当が決まらない請求が {no_cs} 件あり、業務管理部の行だけを出しています"
        ));
    }
    let odd = (a.own.iter())
        .filter(|v| v.kind == PAYMENT_CHECK && v.value == NOT_PAID)
        .filter(|v| (a.marked.get(&v.deal_id)).is_some_and(|of| conflict(NOT_PAID, of).is_some()))
        .count();
    if odd > 0 {
        notes.push(format!(
            "経理の印は「まだ入っていない」でも、HubSpot の債権管理では未入金にも着金待ちにもなっていない請求が {odd} 件あります（「入金の確かめと未入金」の一覧の先頭に並べています）"
        ));
    }
    (rows, notes)
}

/// 「着金待ち」のまま期日を過ぎた債権 (業務管理部の件数の 1 行と、その中身)。
/// 何営業日後から出すかは決まりの表。始まりは、休みを直した後の期日。
/// `in_sheet` は、経理のシートの照らしで入金が見つからなかった請求。`shown` は、1 件ずつの行 (J16e) にもう出した債権
pub(crate) fn waiting_rows(
    read: &Read,
    in_sheet: &HashSet<&str>,
    shown: &HashSet<String>,
    a: &Around,
) -> (Vec<FlowRecord>, Vec<String>) {
    let mut rows = Vec::new();
    let mut undated = 0;
    for r in (read.open.iter()).filter(|r| r.kind == Kind::Waiting && !shown.contains(&r.id)) {
        let Some(due) = r.due_on else {
            undated += 1;
            continue;
        };
        let start = effective_due_on(due, a.cal, a.settings.due_on_holiday);
        if start >= a.today {
            continue;
        }
        let promise = match r.promised_on {
            Some(d) if d >= a.today => format!("・約束日 {} まで待つ", d.format("%m/%d")),
            Some(d) => format!("・約束日 {}", d.format("%m/%d")),
            None => String::new(),
        };
        let sheet = if in_sheet.contains(r.id.as_str()) {
            "・経理のシートでも入金が見つからない"
        } else {
            ""
        };
        rows.push(FlowRecord {
            id: r.id.clone(),
            title: format!("{}{promise}{sheet}", r.line()),
            pipeline: PIPELINE.into(),
            props: BTreeMap::from([(
                RecordSource::WaitingReceivables
                    .start_property()
                    .to_string(),
                start.to_string(),
            )]),
            ..Default::default()
        });
    }
    let mut notes = Vec::new();
    if undated > 0 {
        notes.push(format!(
            "「着金待ち」の請求のうち {undated} 件は、HubSpot に入金日が入っていないので期日を数えられません（「入金の確かめと未入金」の下書きに並べています）"
        ));
    }
    if read.truncated {
        notes.push("債権が多く、読み取りの上限までしか読めていません".into());
    }
    (rows, notes)
}

#[cfg(test)]
#[path = "receivables_tests.rs"]
pub(super) mod tests;
