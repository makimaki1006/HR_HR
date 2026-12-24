//! CS_担当履歴・CS_プロパティ履歴 を作る (非公開リポジトリの `consulting_dataset/sections.py` の
//! `load_owner_hist`、`consulting_dashboard/build_sheets.py` の `despike` / `fold_monthly` の写し)。

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use super::pyfmt::{cell, py_bool, py_float};

/// 一括操作の出どころ (人の判断と混ぜない。印だけ付けて残す)
pub const BULK_SOURCE_TYPES: [&str; 7] = [
    "CRM_UI_BULK_ACTION",
    "BULK_ACTION",
    "IMPORT",
    "MIGRATION",
    "AUTOMATION_PLATFORM",
    "CLONE_OBJECTS",
    "MERGE_OBJECTS",
];

/// 担当の正本の項目
pub const PROP_CONSULTANT: &str = "consultant";

pub const HIST_NUM: [&str; 8] = [
    "oubo",
    "mensetu",
    "syoudaku",
    "naite",
    "saiyomokuhyou",
    "keisaisu",
    "amount",
    "contract_period",
];
pub const HIST_NPS: [&str; 11] = [
    "nps", "nps2", "nps3", "nps4", "nps5", "nps6", "nps7", "nps8", "nps9", "nps10", "nps11",
];
pub const HIST_STR: [&str; 3] = [
    "dealstage",
    "contract_start_date",
    "contract_expiration_date",
];

pub fn hist_props() -> Vec<&'static str> {
    let mut v: Vec<&str> = HIST_NUM.to_vec();
    v.extend(HIST_NPS);
    v.extend(HIST_STR);
    v
}

/// 担当者 (名前は「姓 名」、無ければメール、それも無ければ ID)
#[derive(Clone, Debug)]
pub struct Owner {
    pub name: String,
    pub email: String,
    pub archived: bool,
}

/// 担当者一覧の 1 ページの結果から名簿に足す (退職者の分は後から上書き。Python と同じ)
pub fn add_owners(page: &Value, archived: bool, out: &mut HashMap<String, Owner>) {
    for o in page
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = match o.get("id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let name = format!("{} {}", s("lastName"), s("firstName"))
            .trim()
            .to_string();
        let name = if !name.is_empty() {
            name
        } else if !s("email").is_empty() {
            s("email")
        } else {
            id.clone()
        };
        out.insert(
            id,
            Owner {
                name,
                email: s("email"),
                archived,
            },
        );
    }
}

/// 履歴の 1 行 (時刻, 値, 出どころ)。HubSpot は新しい順で返す
fn history_of(rec: &Value, prop: &str) -> Vec<(String, String, String)> {
    rec.pointer(&format!("/propertiesWithHistory/{prop}"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|h| {
            let s = |k: &str| h.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            (s("timestamp"), s("value"), s("sourceType"))
        })
        .collect()
}

/// CS_担当履歴 の行 (取引の並びは `order`、取引の中は時刻の古い順。同じ担当が続く行と空は除く)
pub fn owner_rows(
    order: &[String],
    recs: &HashMap<String, Value>,
    owners: &HashMap<String, Owner>,
) -> Vec<Vec<(&'static str, String)>> {
    let mut out = Vec::new();
    for did in order {
        let Some(rec) = recs.get(did) else { continue };
        let mut rows = history_of(rec, PROP_CONSULTANT);
        // sorted(key=timestamp) は安定 (同じ時刻は返ってきた順)
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        let mut prev: Option<String> = None;
        for (ts, v, src) in rows {
            if v.is_empty() || prev.as_deref() == Some(v.as_str()) {
                continue;
            }
            let o = owners.get(&v);
            out.push(
                vec![
                    ("date", ts.chars().take(10).collect::<String>()),
                    (
                        "owner",
                        o.map(|o| o.name.clone()).unwrap_or_else(|| v.clone()),
                    ),
                    ("owner_id", v.clone()),
                    ("retired", py_bool(o.is_some_and(|o| o.archived))),
                    ("src", src.clone()),
                    ("bulk", py_bool(BULK_SOURCE_TYPES.contains(&src.as_str()))),
                    ("deal_id", did.clone()),
                ]
                .into_iter()
                .map(|(k, v)| (k, cell(v)))
                .collect(),
            );
            prev = Some(v);
        }
    }
    out
}

/// 入力ミスに見える跳ね上がりを落とす (後ろから見て、直前が直後の 10 倍以上で減っていれば直前を消す)
pub fn despike(pts: &mut Vec<(String, f64)>) -> usize {
    let mut fixed = 0;
    let n = pts.len();
    let mut i = n.saturating_sub(1);
    while i >= 1 {
        if i < pts.len() {
            let (a, b) = (pts[i - 1].1, pts[i].1);
            let big = if b <= 0.0 { a >= 10.0 } else { a / b >= 10.0 };
            if b < a && big {
                pts.remove(i - 1);
                fixed += 1;
            }
        }
        i -= 1;
    }
    fixed
}

/// Python の `float(str(v).replace(",", ""))`
fn parse_num(v: &str) -> Option<f64> {
    super::pyfmt::parse_float(v)
}

/// CS_プロパティ履歴 の行 (月ごとの最後の値)。戻り値の 2 つ目は落とした点の数
pub fn monthly_rows(
    order: &[String],
    recs: &HashMap<String, Value>,
) -> (Vec<Vec<(&'static str, String)>>, usize) {
    let mut out = Vec::new();
    let mut fixed_total = 0;
    for did in order {
        let Some(rec) = recs.get(did) else { continue };
        for prop in hist_props() {
            let mut raw = history_of(rec, prop);
            raw.retain(|(ts, _, _)| !ts.is_empty());
            if raw.is_empty() {
                continue;
            }
            let numeric = HIST_NUM.contains(&prop) || HIST_NPS.contains(&prop);
            // (時刻, 書く値)
            let mut pts: Vec<(String, String)> = if numeric {
                let mut num: Vec<(String, f64)> = raw
                    .iter()
                    .filter_map(|(ts, v, _)| Some((ts.clone(), parse_num(v)?)))
                    .collect();
                if num.is_empty() {
                    continue;
                }
                num.sort_by(|a, b| a.0.cmp(&b.0));
                fixed_total += despike(&mut num);
                num.into_iter().map(|(t, v)| (t, py_float(v))).collect()
            } else {
                let mut s: Vec<(String, String)> =
                    raw.into_iter().map(|(ts, v, _)| (ts, v)).collect();
                s.sort_by(|a, b| a.0.cmp(&b.0));
                s
            };
            let mut by_month: BTreeMap<String, (String, String)> = BTreeMap::new();
            for (ts, v) in pts.drain(..) {
                let month: String = ts.chars().take(7).collect();
                by_month.insert(month, (ts, v));
            }
            for (month, (ts, v)) in by_month {
                out.push(
                    vec![
                        ("deal_id", did.clone()),
                        ("prop", prop.to_string()),
                        ("month", month),
                        ("v", v),
                        ("ts", ts),
                    ]
                    .into_iter()
                    .map(|(k, v)| (k, cell(v)))
                    .collect(),
                );
            }
        }
    }
    (out, fixed_total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 跳ね上がりは10倍以上で減ったときだけ落とす() {
        let mut p = vec![
            ("1".to_string(), 3.0),
            ("2".to_string(), 300.0),
            ("3".to_string(), 30.0),
            ("4".to_string(), 6.0),
        ];
        assert_eq!(despike(&mut p), 1);
        let v: Vec<f64> = p.iter().map(|x| x.1).collect();
        assert_eq!(v, vec![3.0, 30.0, 6.0]);
    }
}
