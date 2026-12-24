//! 台帳の 1 行の形と、記録する行の選び方 (非公開リポジトリの `consulting_snapshot/schema.py` と
//! `collect_snapshot.py` の `build_rows` の写し)。HubSpot・Turso を呼ばない部分。
//!
//! 1 行 = (snapshot_date, deal_id) のその日の観測値。前回記録した行と全部の項目が同じなら書かない (差分だけ)。
//! 空は空のまま NULL で入れる (0 にしない。「応募 0 件」と「まだ入力していない」を分けるため)。

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::Value;

use super::stages::{classify, KIND_WRITABLE};

pub const TABLE: &str = "consulting_snapshot";

/// 値として比べ・保存する項目 (列の順)。stage_group は dealstage から作る。
pub const VALUE_FIELDS: [&str; 11] = [
    "dealstage",
    "stage_group",
    "oubo",
    "mensetu",
    "syoudaku",
    "saiyomokuhyou",
    "kaisu",
    "keisaisu",
    "ikou",
    "amount",
    "contract_period",
];

pub const NUM_FIELDS: [&str; 8] = [
    "oubo",
    "mensetu",
    "syoudaku",
    "saiyomokuhyou",
    "kaisu",
    "keisaisu",
    "amount",
    "contract_period",
];

/// HubSpot から取る項目 (stage_group は作る値なので除く)
pub const HS_PROPS: [&str; 10] = [
    "dealstage",
    "oubo",
    "mensetu",
    "syoudaku",
    "saiyomokuhyou",
    "kaisu",
    "keisaisu",
    "ikou",
    "amount",
    "contract_period",
];

/// 1 回で書く行の上限。全件でも 4 千行ほどなので、超えたら想定違いとして書かない
pub const RUN_BUDGET_ROWS: usize = 20_000;

fn is_num(f: &str) -> bool {
    NUM_FIELDS.contains(&f)
}

/// 正規化した 1 つの値
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum V {
    Num(f64),
    Text(String),
}

pub type Norm = Vec<Option<V>>;

/// 数の項目 → f64。空は None (0 にしない)。読めない文字も None (Python `num`)
pub fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() {
                None
            } else {
                s.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

/// 文字の項目 → 前後の空白を除いた文字。空は None (Python `text`)
pub fn text(v: Option<&Value>) -> Option<String> {
    let s = match v? {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        _ => return None,
    };
    (!s.is_empty()).then_some(s)
}

/// 比べる・保存するための正規化 (HubSpot の項目でも、台帳の行でも通る)
pub fn normalize(row: &serde_json::Map<String, Value>) -> Norm {
    VALUE_FIELDS
        .iter()
        .map(|f| {
            if is_num(f) {
                num(row.get(*f)).map(V::Num)
            } else {
                text(row.get(*f)).map(V::Text)
            }
        })
        .collect()
}

/// 記録する 1 行
#[derive(Clone, Debug, Serialize)]
pub struct LedgerRow {
    pub snapshot_date: String,
    pub deal_id: String,
    pub values: Norm,
    pub captured_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// 稼働中 (書込可) と、稼働中から外れた回だけ
    Writable,
    /// 全件 (初回・基準の取り直し)
    All,
}

/// 記録する行を選ぶ。`deals` は HubSpot の取引 (ID の昇順)、`latest` は取引ごとの台帳の最新の行。
/// 戻り値は (行, 内訳)。
pub fn build_rows(
    deals: &[(String, serde_json::Map<String, Value>)],
    latest: &HashMap<String, serde_json::Map<String, Value>>,
    snapshot_date: &str,
    scope: Scope,
    captured_at: &str,
) -> (Vec<LedgerRow>, BTreeMap<String, usize>) {
    let mut rows = Vec::new();
    let mut stat: BTreeMap<String, usize> = BTreeMap::new();
    let mut bump = |k: String| *stat.entry(k).or_default() += 1;
    for (id, props) in deals {
        let stage = props.get("dealstage").and_then(Value::as_str).unwrap_or("");
        let group = classify(stage);
        bump(format!("stage:{group}"));
        let mut cur = props.clone();
        cur.insert("stage_group".into(), Value::String(group.into()));
        let prev = latest.get(id);
        if scope == Scope::Writable {
            let was_writable = prev
                .and_then(|p| p.get("stage_group"))
                .and_then(Value::as_str)
                == Some(KIND_WRITABLE);
            if group != KIND_WRITABLE && !was_writable {
                bump("skip:対象外(稼働中でない)".into());
                continue;
            }
            if group != KIND_WRITABLE && was_writable {
                bump("離脱の記録(稼働中から外れた)".into());
            }
        }
        let now = normalize(&cur);
        match prev {
            Some(p) if normalize(p) == now => {
                bump("skip:前回と同じ".into());
                continue;
            }
            Some(_) => bump("変化あり".into()),
            None => bump("新規(初回記録)".into()),
        }
        rows.push(LedgerRow {
            snapshot_date: snapshot_date.to_string(),
            deal_id: id.clone(),
            values: now,
            captured_at: captured_at.to_string(),
        });
    }
    (rows, stat)
}

/// 列の一覧 (SQL の列の順)
pub fn columns() -> Vec<&'static str> {
    let mut c = vec!["snapshot_date", "deal_id"];
    c.extend(VALUE_FIELDS);
    c.push("captured_at");
    c
}

pub fn ddl() -> [String; 3] {
    let cols: Vec<String> = columns()
        .iter()
        .map(|c| format!("\"{c}\" {}", if is_num(c) { "REAL" } else { "TEXT" }))
        .collect();
    [
        format!(
            "CREATE TABLE IF NOT EXISTS \"{TABLE}\" ({}, PRIMARY KEY (snapshot_date, deal_id))",
            cols.join(", ")
        ),
        format!("CREATE INDEX IF NOT EXISTS \"{TABLE}_deal_idx\" ON \"{TABLE}\" (deal_id, snapshot_date)"),
        "CREATE TABLE IF NOT EXISTS \"_meta\" (table_name TEXT PRIMARY KEY, updated_at TEXT, \
         row_count INTEGER, source_csv TEXT, run_id TEXT)"
            .to_string(),
    ]
}

fn lit_text(s: &str) -> String {
    format!("'{}'", s.replace('\0', "").replace('\'', "''"))
}

fn lit(v: &Option<V>) -> String {
    match v {
        None => "NULL".into(),
        Some(V::Num(f)) if f.is_finite() => format!("{f:?}"),
        Some(V::Num(_)) => "NULL".into(),
        Some(V::Text(s)) if s.is_empty() => "NULL".into(),
        Some(V::Text(s)) => lit_text(s),
    }
}

/// 1 文あたりの行数 (Python と同じ)
pub const ROWS_PER_STMT: usize = 200;

/// `INSERT OR REPLACE` の文を 200 行ずつ作る (複数行の VALUES をつなぐ)
pub fn insert_statements(rows: &[LedgerRow]) -> Vec<String> {
    let cols: Vec<String> = columns().iter().map(|c| format!("\"{c}\"")).collect();
    let prefix = format!(
        "INSERT OR REPLACE INTO \"{TABLE}\" ({}) VALUES ",
        cols.join(", ")
    );
    rows.chunks(ROWS_PER_STMT)
        .map(|chunk| {
            let values: Vec<String> = chunk
                .iter()
                .map(|r| {
                    let mut cells = vec![lit_text(&r.snapshot_date), lit_text(&r.deal_id)];
                    cells.extend(r.values.iter().map(lit));
                    cells.push(lit_text(&r.captured_at));
                    format!("({})", cells.join(","))
                })
                .collect();
            format!("{prefix}{}", values.join(","))
        })
        .collect()
}

/// 取引ごとの最新の 1 行を読む SQL
pub fn latest_sql() -> String {
    let cols: Vec<String> = columns().iter().map(|c| format!("s.\"{c}\"")).collect();
    format!(
        "SELECT {} FROM \"{TABLE}\" s JOIN (SELECT deal_id, MAX(snapshot_date) AS md FROM \"{TABLE}\" \
         GROUP BY deal_id) m ON s.deal_id = m.deal_id AND s.snapshot_date = m.md",
        cols.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> serde_json::Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn 空は0にせず_同じ値なら書かない() {
        // HubSpot は文字、台帳は数で返る。同じ値なら同じとみなす
        let hs =
            map(json!({"dealstage": "52016156", "oubo": "3", "mensetu": "", "amount": "150000"}));
        let db = map(
            json!({"dealstage": "52016156", "stage_group": "書込可", "oubo": 3.0,
                             "mensetu": null, "amount": 150000.0}),
        );
        let deals = vec![("1".to_string(), hs.clone())];
        let latest: HashMap<_, _> = [("1".to_string(), db)].into();
        let (rows, stat) = build_rows(&deals, &latest, "2026-12-24", Scope::Writable, "t");
        assert!(rows.is_empty());
        assert_eq!(stat["skip:前回と同じ"], 1);

        // 面接数が入った
        let mut hs2 = hs.clone();
        hs2.insert("mensetu".into(), json!("1"));
        let (rows, _) = build_rows(
            &[("1".into(), hs2)],
            &latest,
            "2026-12-24",
            Scope::Writable,
            "t",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].values[3], Some(V::Num(1.0)));
        assert_eq!(rows[0].values[4], None); // syoudaku は空のまま
    }

    #[test]
    fn 稼働中から外れた回だけ記録し_その後は追わない() {
        let latest: HashMap<_, _> = [(
            "1".to_string(),
            map(json!({"dealstage": "52016156", "stage_group": "書込可", "oubo": 3.0})),
        )]
        .into();
        // 解約済になった
        let gone = map(json!({"dealstage": "90598807", "oubo": "3"}));
        let (rows, _) = build_rows(
            &[("1".into(), gone.clone())],
            &latest,
            "d",
            Scope::Writable,
            "t",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].values[1], Some(V::Text("解約済".into())));
        // 次の日 (最新の行が解約済) は追わない
        let latest2: HashMap<_, _> = [(
            "1".to_string(),
            map(json!({"dealstage": "90598807", "stage_group": "解約済", "oubo": 3.0})),
        )]
        .into();
        let (rows, _) = build_rows(
            &[("1".into(), gone.clone())],
            &latest2,
            "d",
            Scope::Writable,
            "t",
        );
        assert!(rows.is_empty());
        // 全件なら、初めての取引は書く
        let (rows, _) = build_rows(&[("2".into(), gone)], &latest2, "d", Scope::All, "t");
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn insert_の文は空を_null_に_引用符を重ねる() {
        let r = LedgerRow {
            snapshot_date: "2026-12-24".into(),
            deal_id: "1".into(),
            values: vec![
                Some(V::Text("52016156".into())),
                Some(V::Text("書込可".into())),
                Some(V::Num(3.0)),
                None,
                None,
                None,
                None,
                None,
                Some(V::Text("a'b".into())),
                Some(V::Num(1.5)),
                None,
            ],
            captured_at: "2026-12-24T13:00:00Z".into(),
        };
        let s = insert_statements(&[r]);
        assert_eq!(s.len(), 1);
        assert!(s[0].ends_with(
            "('2026-12-24','1','52016156','書込可',3.0,NULL,NULL,NULL,NULL,NULL,'a''b',1.5,NULL,'2026-12-24T13:00:00Z')"
        ));
    }
}
