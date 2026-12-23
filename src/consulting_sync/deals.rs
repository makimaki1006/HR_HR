//! CS_取引・CS_顧客 を作る (非公開リポジトリの `consulting_dataset/build_payload.py` の
//! `build_records` / `build_customers` の写し)。列の名前・順・値の書き方は Python と同じ。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{Duration, NaiveDate};
use serde_json::Value;

use super::pyfmt::{cell, json_bool_map, json_list, opt_float, py_bool, py_float};
use super::renewal::{self, DealIn};
use crate::consulting_snapshot::stages::{self, KIND_WRITABLE};

/// 直近 3 か月に始まった契約は打ち切り扱い
const CENSOR_DAYS: i64 = 90;
const EMP_OUTLIER: f64 = 100_000.0;
const EMP_ENTERPRISE: f64 = 1_000.0;
const MONTHLY_FOCUS: f64 = 300_000.0;
const MULTI_SITE: usize = 3;

pub const DEAL_PROPS: [&str; 22] = [
    "dealname",
    "dealstage",
    "pipeline",
    "code_of_customer",
    "houjin",
    "contract_type",
    "contract_period",
    "contract_start_date",
    "contract_expiration_date",
    "closedate",
    "amount",
    "oubo",
    "mensetu",
    "syoudaku",
    "saiyomokuhyou",
    "kaisu",
    "keisaisu",
    "kigyouzentaininzuu",
    "ikou",
    "createdate",
    "hs_lastmodifieddate",
    "hubspot_owner_id",
];

/// HubSpot の取引 1 件 (ID と項目)
#[derive(Clone, Debug, Default)]
pub struct DealRaw {
    pub id: String,
    pub props: BTreeMap<String, String>,
}

impl DealRaw {
    fn get(&self, k: &str) -> &str {
        self.props.get(k).map(String::as_str).unwrap_or("")
    }
}

/// Python の `num` (`float(v)`。空・読めない値は None)
fn num(v: &str) -> Option<f64> {
    let s = v.trim();
    if s.is_empty() {
        None
    } else {
        s.parse::<f64>().ok()
    }
}

/// 法人番号: 13 桁だけ有効 (Python の `norm_houjin`。NFKC → 空白・ハイフン類を除く)
pub fn norm_houjin(v: &str) -> Option<String> {
    use unicode_normalization::UnicodeNormalization;
    if v.is_empty() {
        return None;
    }
    let s: String = v.nfkc().collect::<String>();
    let s: String = s
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '‐' | '―' | 'ー' | '−'))
        .collect();
    (s.len() == 13 && s.chars().all(|c| c.is_ascii_digit())).then_some(s)
}

fn ratio(n: Option<f64>, d: Option<f64>) -> Option<f64> {
    match (n, d) {
        (Some(n), Some(d)) if d != 0.0 => Some(n / d),
        _ => None,
    }
}

fn head10(s: &str) -> String {
    s.chars().take(10).collect()
}

fn opt_text(s: &str) -> String {
    s.to_string()
}

/// CS_取引 の 1 行
#[derive(Clone, Debug)]
pub struct Record {
    pub deal_id: String,
    pub dealname: String,
    pub dealstage: String,
    pub houjin: Option<String>,
    pub houjin_resolved: Option<String>,
    pub houjin_source: Option<&'static str>,
    pub amount: Option<f64>,
    pub monthly_amount: Option<f64>,
    pub oubo: Option<f64>,
    pub mensetu: Option<f64>,
    pub syoudaku: Option<f64>,
    pub kigyouzentaininzuu_valid: Option<f64>,
    pub renewal_no: i64,
    pub contract_round: Option<i64>,
    pub kyoten_name: String,
    pub kyoten_key: String,
    pub display_name: String,
    pub is_active: bool,
    pub contract_start_date: Option<String>,
    pub contract_expiration_date: Option<String>,
    /// シートに書く (列名, 値)。Python の辞書の順
    pub cells: Vec<(&'static str, String)>,
}

/// 取引ごとの行を作る。`assoc` は取引 → 会社 ID、`comp_houjin` は会社 → 法人番号 (正規化前)、
/// `enums` は項目 → (値 → 表示名)。戻り値の 2 つ目は「取引と会社で法人番号が食い違う」件数。
pub fn build_records(
    deals: &[DealRaw],
    assoc: &HashMap<String, Vec<String>>,
    comp_houjin: &HashMap<String, String>,
    enums: &HashMap<String, HashMap<String, String>>,
    today: NaiveDate,
) -> (Vec<Record>, usize) {
    let censor_from = (today - Duration::days(CENSOR_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    let comp_h: HashMap<&str, Option<String>> = comp_houjin
        .iter()
        .map(|(c, h)| (c.as_str(), norm_houjin(h)))
        .collect();
    let ins: Vec<DealIn> = deals
        .iter()
        .map(|d| DealIn {
            id: d.id.clone(),
            dealname: d.get("dealname").into(),
            code_of_customer: d.get("code_of_customer").into(),
            contract_start_date: d.get("contract_start_date").into(),
            createdate: d.get("createdate").into(),
        })
        .collect();
    let assigned = renewal::assign(&ins);
    let label = |prop: &str, v: &str| -> String {
        enums
            .get(prop)
            .and_then(|m| m.get(v))
            .cloned()
            .unwrap_or_default()
    };
    let mut mismatch = 0usize;
    let mut out = Vec::with_capacity(deals.len());
    for d in deals {
        let nm = d.get("dealname");
        let own = norm_houjin(d.get("houjin"));
        let cset: BTreeSet<String> = assoc
            .get(&d.id)
            .map(|cs| {
                cs.iter()
                    .filter_map(|c| comp_h.get(c.as_str()).cloned().flatten())
                    .collect()
            })
            .unwrap_or_default();
        let (resolved, source) = if let Some(o) = &own {
            if cset.len() == 1 && cset.iter().next() != Some(o) {
                mismatch += 1;
            }
            (Some(o.clone()), Some("deal"))
        } else if cset.len() == 1 {
            (cset.iter().next().cloned(), Some("company"))
        } else {
            (None, None)
        };
        let amount = num(d.get("amount"));
        let period = num(d.get("contract_period"));
        let csd = head10(d.get("contract_start_date"));
        let ced = head10(d.get("contract_expiration_date"));
        let emp = num(d.get("kigyouzentaininzuu"));
        let (oubo, mensetu) = (num(d.get("oubo")), num(d.get("mensetu")));
        let (syoudaku, target) = (num(d.get("syoudaku")), num(d.get("saiyomokuhyou")));
        let rn = assigned.get(&d.id);
        let stage = d.get("dealstage");
        let group = stages::classify(stage);
        let monthly = match (amount, period) {
            (Some(a), Some(p)) if p != 0.0 => Some(a / p),
            _ => None,
        };
        let emp_valid = emp.filter(|e| *e < EMP_OUTLIER);
        let renewal_no = rn.map(|r| r.renewal_no).unwrap_or(0);
        let contract_round = rn.map(|r| r.contract_round);
        let kyoten_name = renewal::display_name(nm);
        let kyoten_key = renewal::kyoten_key(nm);
        let is_active = group == KIND_WRITABLE;
        let csd_o = (!csd.is_empty()).then(|| csd.clone());
        let ced_o = (!ced.is_empty()).then(|| ced.clone());
        let o = |v: &Option<String>| v.clone().unwrap_or_default();
        let cells: Vec<(&'static str, String)> = vec![
            ("deal_id", d.id.clone()),
            ("dealname", opt_text(nm)),
            ("dealstage", opt_text(stage)),
            ("dealstage_label", stages::label(stage).to_string()),
            ("stage_group", group.to_string()),
            ("code_of_customer", opt_text(d.get("code_of_customer"))),
            ("houjin", o(&own)),
            ("houjin_resolved", o(&resolved)),
            ("houjin_source", source.unwrap_or("").to_string()),
            ("hubspot_owner_id", opt_text(d.get("hubspot_owner_id"))),
            ("contract_type", opt_text(d.get("contract_type"))),
            (
                "contract_type_label",
                label("contract_type", d.get("contract_type")),
            ),
            ("contract_period", opt_float(period)),
            ("contract_start_date", csd.clone()),
            ("contract_expiration_date", ced.clone()),
            ("closedate", head10(d.get("closedate"))),
            ("createdate", head10(d.get("createdate"))),
            ("amount", opt_float(amount)),
            ("monthly_amount", opt_float(monthly)),
            ("oubo", opt_float(oubo)),
            ("mensetu", opt_float(mensetu)),
            ("syoudaku", opt_float(syoudaku)),
            ("saiyomokuhyou", opt_float(target)),
            ("kaisu", opt_float(num(d.get("kaisu")))),
            ("keisaisu", opt_float(num(d.get("keisaisu")))),
            ("kigyouzentaininzuu", opt_float(emp)),
            ("kigyouzentaininzuu_valid", opt_float(emp_valid)),
            ("ikou", opt_text(d.get("ikou"))),
            ("ikou_label", label("ikou", d.get("ikou"))),
            ("renewal_no", renewal_no.to_string()),
            (
                "contract_round",
                contract_round.map(|r| r.to_string()).unwrap_or_default(),
            ),
            (
                "renewal_source",
                rn.map(|r| r.source.to_string()).unwrap_or_default(),
            ),
            (
                "renewal_series_source",
                rn.map(|r| r.series_source.to_string()).unwrap_or_default(),
            ),
            (
                "renewal_warnings",
                json_list(&rn.map(|r| r.warnings.clone()).unwrap_or_default()),
            ),
            ("contract_kind", renewal::contract_kind(nm)),
            ("kyoten_name", kyoten_name.clone()),
            ("kyoten_key", kyoten_key.clone()),
            ("display_name", kyoten_name.clone()),
            ("is_active", py_bool(is_active)),
            (
                "right_censored",
                py_bool(!csd.is_empty() && csd >= censor_from),
            ),
            ("rate_tassei", opt_float(ratio(syoudaku, target))),
            ("rate_mensetu", opt_float(ratio(mensetu, oubo))),
            ("rate_saiyo", opt_float(ratio(syoudaku, mensetu))),
        ]
        .into_iter()
        .map(|(k, v)| (k, cell(v)))
        .collect();
        out.push(Record {
            deal_id: d.id.clone(),
            dealname: nm.to_string(),
            dealstage: stage.to_string(),
            houjin: own,
            houjin_resolved: resolved,
            houjin_source: source,
            amount,
            monthly_amount: monthly,
            oubo,
            mensetu,
            syoudaku,
            kigyouzentaininzuu_valid: emp_valid,
            renewal_no,
            contract_round,
            display_name: kyoten_name.clone(),
            kyoten_name,
            kyoten_key,
            is_active,
            contract_start_date: csd_o,
            contract_expiration_date: ced_o,
            cells,
        });
    }
    (out, mismatch)
}

/// Python の `sum(...)` (0 から足す。何も無ければ整数の 0 → "0")
fn py_sum(vals: impl Iterator<Item = f64>) -> String {
    let mut any = false;
    let mut s = 0.0;
    for v in vals {
        any = true;
        s += v;
    }
    if any {
        py_float(s)
    } else {
        "0".into()
    }
}

/// 名前の数を数えて、多い順 → 短い順 → 名前順の先頭 (Python の代表名の選び方)
fn pick(counts: &BTreeMap<String, usize>) -> Option<String> {
    counts
        .iter()
        .min_by(|a, b| {
            b.1.cmp(a.1)
                .then(a.0.chars().count().cmp(&b.0.chars().count()))
                .then(a.0.cmp(b.0))
        })
        .map(|(k, _)| k.clone())
}

/// CS_顧客 (法人ごと)。並びは生涯の金額の多い順 (同じなら最初に出た順)
pub fn build_customers(
    records: &[Record],
    assoc: &HashMap<String, Vec<String>>,
    comp_name: &HashMap<String, String>,
) -> Vec<Vec<(&'static str, String)>> {
    // 法人番号の最初に出た順を保つ (Python の dict と同じ)
    let mut order: Vec<String> = Vec::new();
    let mut by_h: HashMap<String, Vec<&Record>> = HashMap::new();
    for r in records {
        if let Some(h) = &r.houjin_resolved {
            if !by_h.contains_key(h) {
                order.push(h.clone());
            }
            by_h.entry(h.clone()).or_default().push(r);
        }
    }
    let mut out: Vec<(f64, Vec<(&'static str, String)>)> = Vec::new();
    for h in order {
        let rs = &by_h[&h];
        let mut names: BTreeMap<String, usize> = BTreeMap::new();
        for r in rs.iter().filter(|r| !r.display_name.is_empty()) {
            *names.entry(r.display_name.clone()).or_default() += 1;
        }
        let rep = pick(&names).unwrap_or_default();
        let mut kmap: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
        for r in rs.iter().filter(|r| !r.kyoten_key.is_empty()) {
            *kmap
                .entry(r.kyoten_key.clone())
                .or_default()
                .entry(r.kyoten_name.clone())
                .or_default() += 1;
        }
        let kyoten: BTreeSet<String> = kmap.values().filter_map(pick).collect();
        let ltv_v: f64 = rs.iter().filter_map(|r| r.amount).sum();
        let ltv = py_sum(rs.iter().filter_map(|r| r.amount));
        let emp_max = rs
            .iter()
            .filter_map(|r| r.kigyouzentaininzuu_valid)
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        let monthly_max = rs
            .iter()
            .filter_map(|r| r.monthly_amount)
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        let active = rs.iter().filter(|r| r.is_active).count();
        let f_monthly = monthly_max.is_some_and(|m| m >= MONTHLY_FOCUS);
        let f_ent = emp_max.is_some_and(|e| e >= EMP_ENTERPRISE);
        let f_multi = kyoten.len() >= MULTI_SITE;
        let flags = json_bool_map(&[
            ("monthly_over_300k", f_monthly),
            ("enterprise", f_ent),
            ("multi_site", f_multi),
            ("any", f_monthly || f_ent || f_multi),
        ]);
        let starts: Vec<&String> = rs
            .iter()
            .filter_map(|r| r.contract_start_date.as_ref())
            .collect();
        let expiries: Vec<&String> = rs
            .iter()
            .filter_map(|r| r.contract_expiration_date.as_ref())
            .collect();
        let comps: BTreeSet<String> = rs
            .iter()
            .flat_map(|r| assoc.get(&r.deal_id).into_iter().flatten())
            .map(|c| comp_name.get(c).cloned().unwrap_or_default())
            .filter(|n| !n.is_empty())
            .collect();
        let comps: Vec<String> = comps.into_iter().take(5).collect();
        let kyoten_v: Vec<String> = kyoten.iter().cloned().collect();
        let row: Vec<(&'static str, String)> = vec![
            ("houjin", h.clone()),
            ("代表社名", rep),
            ("company_names", json_list(&comps)),
            ("deal_count", rs.len().to_string()),
            ("kyoten_unique", kyoten.len().to_string()),
            ("kyoten_names", json_list(&kyoten_v)),
            ("ltv", ltv),
            (
                "max_renewal_no",
                rs.iter()
                    .map(|r| r.renewal_no)
                    .max()
                    .unwrap_or(0)
                    .to_string(),
            ),
            (
                "max_contract_round",
                rs.iter()
                    .map(|r| r.contract_round.unwrap_or(0))
                    .max()
                    .unwrap_or(0)
                    .to_string(),
            ),
            ("active_deal_count", active.to_string()),
            ("oubo_total", py_sum(rs.iter().filter_map(|r| r.oubo))),
            ("mensetu_total", py_sum(rs.iter().filter_map(|r| r.mensetu))),
            (
                "syoudaku_total",
                py_sum(rs.iter().filter_map(|r| r.syoudaku)),
            ),
            ("kigyouzentaininzuu", opt_float(emp_max)),
            ("monthly_amount_max", opt_float(monthly_max)),
            (
                "first_contract_start",
                starts
                    .iter()
                    .min()
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
            ),
            (
                "last_contract_start",
                starts
                    .iter()
                    .max()
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
            ),
            (
                "last_expiration",
                expiries
                    .iter()
                    .max()
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
            ),
            ("is_display_target", py_bool(active > 0)),
            ("focus_flags", flags),
        ]
        .into_iter()
        .map(|(k, v)| (k, cell(v)))
        .collect();
        out.push((ltv_v, row));
    }
    // 生涯の金額の多い順。sort_by は安定なので、同じ金額は最初に出た順のまま
    out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    out.into_iter().map(|(_, r)| r).collect()
}

/// HubSpot の enum の選択肢 (値 → 表示名) を、プロパティ定義の一覧から取り出す
pub fn enum_labels(defs: &Value, props: &[&str]) -> HashMap<String, HashMap<String, String>> {
    let mut out = HashMap::new();
    for p in defs
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = p.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !props.contains(&name) {
            continue;
        }
        let m: HashMap<String, String> = p
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|o| {
                Some((
                    o.get("value")?.as_str()?.to_string(),
                    o.get("label")?.as_str()?.to_string(),
                ))
            })
            .collect();
        out.insert(name.to_string(), m);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 法人番号は13桁だけ() {
        assert_eq!(
            norm_houjin("1234-5678-90123").as_deref(),
            Some("1234567890123")
        );
        assert_eq!(
            norm_houjin("１２３４５６７８９０１２３").as_deref(),
            Some("1234567890123")
        );
        assert_eq!(norm_houjin("123"), None);
        assert_eq!(norm_houjin(""), None);
    }

    #[test]
    fn 金額の合計は何も無ければ_0() {
        assert_eq!(py_sum(std::iter::empty()), "0");
        assert_eq!(py_sum([1.0, 2.5].into_iter()), "3.5");
    }
}
