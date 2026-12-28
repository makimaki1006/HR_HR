//! CS_MTG・CS_MTG結び付け待ち・CS_担当交代 の表を組む。
//!
//! Python の `sections.load_mtg`・`history.recording_rows`・`fill_from_sheet.append_events` /
//! `finalize` (CS_MTG の `enrich_meetings`・`correct_sheet_links`)・`fill_from_sheet.handover`・
//! `consulting_owner/analyze_handover_reality.py`・`sections.load_handover` と同じ。
//!
//! Python と違うところ: 担当交代の前後 90 日の通話の数 (`call_before` / `call_after`) は数えない
//! (通話の一覧を持たない)。前後の窓が手元のデータに収まる交代だけが数える対象で、夜の更新で足す行
//! (前回の続きの日以降の交代) はいつも窓に収まらず空になるので、表の値は変わらない。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use serde_json::{json, Map, Value};

use super::super::pyfmt::{cell, py_flat};
use super::super::Table;
use super::link::{s, Row, WAIT_COLS};

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

fn head10(x: &str) -> String {
    x.chars().take(10).collect()
}

fn get(m: &Map<String, Value>, k: &str) -> String {
    match m.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => py_flat(v),
    }
}

/// 表の行を (列名 → 値) にする
pub fn table_maps(t: &Table) -> Vec<Map<String, Value>> {
    t.rows
        .iter()
        .map(|r| {
            t.cols
                .iter()
                .cloned()
                .zip(r.iter().map(|v| Value::String(v.clone())))
                .collect()
        })
        .collect()
}

/// 行を表にする (前回の列 + 新しい列、値は Python の `_flat` と同じ文字)
pub fn to_table(base_cols: &[String], rows: &[Map<String, Value>]) -> Table {
    let mut cols: Vec<String> = base_cols.to_vec();
    for r in rows {
        for k in r.keys() {
            if !cols.contains(k) {
                cols.push(k.clone());
            }
        }
    }
    let rows = rows
        .iter()
        .map(|r| {
            cols.iter()
                .map(|c| cell(r.get(c).map(py_flat).unwrap_or_default()))
                .collect()
        })
        .collect();
    Table { cols, rows }
}

/// 前回の行は全部そのまま、新しい行はキーが揃い日付が `since` 以降で前回に無いものだけ足す
/// (Python の `append_events`)
pub fn append_events(
    old: Vec<Map<String, Value>>,
    new: &[Map<String, Value>],
    keys: &[&str],
    date_col: &str,
    since: &str,
) -> Vec<Map<String, Value>> {
    let key = |r: &Map<String, Value>| -> Vec<String> { keys.iter().map(|k| get(r, k)).collect() };
    let mut seen: HashSet<Vec<String>> = old.iter().map(key).collect();
    let mut out = old;
    for row in new {
        let k = key(row);
        let day = head10(&get(row, date_col));
        if k.iter().all(|x| !x.is_empty()) && day.as_str() >= since && !seen.contains(&k) {
            seen.insert(k);
            out.push(row.clone());
        }
    }
    out
}

const FIELD_MAP: [(&str, &str, &str); 3] = [
    ("やること", "yakusoku", "task"),
    ("顧客の懸念", "kenen", "point"),
    ("前向きシグナル", "zenmuki", "point"),
];

/// 取引ごとの MTG (Python の `sections.load_mtg`)。取引の順と、取引の中は開催日の順
pub fn load_mtg(
    linked: &[Row],
    extracted: &HashMap<String, &Value>,
) -> Vec<(String, Vec<Map<String, Value>>)> {
    let mut order: Vec<String> = Vec::new();
    let mut by_deal: HashMap<String, Vec<Map<String, Value>>> = HashMap::new();
    for r in linked {
        let c = &r.cells;
        let did = get(c, "deal_id");
        if did.is_empty() {
            continue;
        }
        let uuid = c.get("録画UUID").cloned().unwrap_or(Value::Null);
        let mut m = Map::new();
        m.insert("録画UUID".into(), uuid.clone());
        for k in [
            "開催日",
            "開催日時(JST)",
            "件名",
            "所要分",
            "ホスト氏名",
            "確度",
        ] {
            m.insert(k.into(), c.get(k).cloned().unwrap_or(Value::Null));
        }
        m.insert(
            "紐づけの理由".into(),
            c.get("理由").cloned().unwrap_or(Value::Null),
        );
        for k in [
            "議題",
            "決定事項",
            "やること",
            "顧客の懸念",
            "前向きシグナル",
            "次回予定",
            "リスク判定",
            "リスク理由",
            "リスク根拠(引用)",
        ] {
            m.insert(k.into(), json!(""));
        }
        m.insert("_src".into(), json!("未抽出"));
        if let Some(e) = uuid.as_str().and_then(|u| extracted.get(u).copied()) {
            m.insert("_src".into(), json!("実データ"));
            m.insert("MTG種別".into(), or_empty(e.get("mtg_type")));
            for (jp, key, sub) in FIELD_MAP {
                let parts: Vec<String> = e
                    .get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|x| match x.get(sub) {
                        Some(Value::String(t)) if !t.is_empty() => Some(t.clone()),
                        Some(Value::Null) | None => None,
                        Some(Value::String(_)) => None,
                        Some(v) => Some(py_flat(v)),
                    })
                    .collect();
                m.insert(jp.into(), json!(parts.join("、")));
            }
            m.insert("次回予定".into(), or_empty(e.get("next_mtg")));
            let risk = e
                .get("kaiyaku_risk")
                .filter(|v| truthy(v))
                .cloned()
                .unwrap_or(json!({}));
            m.insert("リスク判定".into(), or_empty(risk.get("level")));
            m.insert("リスク理由".into(), or_empty(risk.get("riyuu")));
            let q = risk
                .get("quotes")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .map(|q| or_empty(q.get("quote")))
                .unwrap_or(json!(""));
            let has = risk
                .get("quotes")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            m.insert("リスク根拠(引用)".into(), if has { q } else { json!("") });
            let mut ex = Map::new();
            for k in [
                "mtg_type",
                "saiyou_shinchoku",
                "kenen",
                "zenmuki",
                "shisaku",
                "yakusoku",
                "keiyaku",
                "kaiyaku_risk",
                "next_mtg",
                "_quote_stats",
            ] {
                ex.insert(k.into(), e.get(k).cloned().unwrap_or(Value::Null));
            }
            m.insert("抽出".into(), Value::Object(ex));
        }
        if !by_deal.contains_key(&did) {
            order.push(did.clone());
        }
        by_deal.entry(did).or_default().push(m);
    }
    order
        .into_iter()
        .map(|d| {
            let mut ms = by_deal.remove(&d).unwrap_or_default();
            ms.sort_by_key(|x| get(x, "開催日"));
            (d, ms)
        })
        .collect()
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(x) => !x.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
    }
}

/// `x or ""`
fn or_empty(v: Option<&Value>) -> Value {
    match v {
        Some(x) if truthy(x) => x.clone(),
        _ => json!(""),
    }
}

const ID_REASON: &str = "案内メールのZoom会議IDと開催日の契約期間が一致";

/// 会議番号で取引が分かる録画を当てる (Python の `history.recording_rows`)
pub fn recording_rows(rows: Vec<Map<String, Value>>, links: &[Value]) -> Vec<Map<String, Value>> {
    let mut by_uuid: Map<String, Value> = Map::new();
    for l in links {
        by_uuid.insert(s(l, "uuid"), l.clone());
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for mut row in rows {
        let uuid = get(&row, "録画UUID");
        if let Some(l) = by_uuid.get(&uuid) {
            row.insert("deal_id".into(), json!(s(l, "deal_id")));
            row.insert("確度".into(), json!("高"));
            row.insert("紐づけの理由".into(), json!(ID_REASON));
            seen.insert(uuid);
        }
        out.push(row);
    }
    for (uuid, l) in &by_uuid {
        if seen.contains(uuid) {
            continue;
        }
        let start = s(l, "start_jst");
        let mut m = Map::new();
        m.insert("録画UUID".into(), json!(uuid));
        m.insert("deal_id".into(), json!(s(l, "deal_id")));
        m.insert("開催日".into(), json!(head10(&start)));
        m.insert("開催日時(JST)".into(), json!(start));
        m.insert("件名".into(), json!(s(l, "topic")));
        m.insert("確度".into(), json!("高"));
        m.insert("紐づけの理由".into(), json!(ID_REASON));
        m.insert("_src".into(), json!("未抽出"));
        out.push(m);
    }
    out
}

/// Python の `nightly.enrich_meetings`
pub fn enrich_meetings(
    old: Vec<Map<String, Value>>,
    new: &[Map<String, Value>],
) -> Vec<Map<String, Value>> {
    let by_id: HashMap<String, &Map<String, Value>> = new
        .iter()
        .filter(|r| get(r, "_src") == "実データ")
        .map(|r| (get(r, "録画UUID"), r))
        .collect();
    old.into_iter()
        .map(|mut row| {
            if let Some(u) = by_id.get(&get(&row, "録画UUID")) {
                if get(&row, "_src") != "実データ" {
                    for (k, v) in u.iter() {
                        let empty = row.get(k).is_none_or(|x| !truthy(x));
                        if empty || k == "_src" {
                            row.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            row
        })
        .collect()
}

/// Python の `link_zero.correct_sheet_links`
pub fn correct_sheet_links(
    old: Vec<Map<String, Value>>,
    new: &[Map<String, Value>],
) -> Vec<Map<String, Value>> {
    let mut updates: HashMap<String, &Map<String, Value>> = HashMap::new();
    for r in new {
        updates.insert(get(r, "録画UUID"), r);
    }
    old.into_iter()
        .map(|mut r| {
            let uuid = get(&r, "録画UUID");
            let Some(u) = updates.get(&uuid).filter(|_| r.contains_key("録画UUID")) else {
                return r;
            };
            let reason = get(u, "紐づけの理由");
            let ok = get(&r, "deal_id") == get(u, "deal_id")
                || reason.starts_with("案内メール")
                || reason.starts_with("過去の同じZoom")
                || u.get("_validated_automatic").and_then(Value::as_bool) == Some(true);
            if ok {
                for k in ["deal_id", "確度", "紐づけの理由"] {
                    r.insert(k.into(), u.get(k).cloned().unwrap_or(json!("")));
                }
            }
            r
        })
        .collect()
}

/// CS_MTG を組む (前回の表 + 今回の結び付け)。`new` も返す (担当交代が使う)
pub fn build_mtg(
    baseline: &Table,
    linked: &[Row],
    extracted: &HashMap<String, &Value>,
    links: &[Value],
) -> (Table, Vec<Map<String, Value>>) {
    let grouped = load_mtg(linked, extracted);
    let mut mtg_rows = Vec::new();
    let mut plain = Vec::new();
    for (did, ms) in grouped {
        for mut m in ms {
            m.insert("deal_id".into(), json!(did));
            plain.push(m.clone());
            mtg_rows.push(m);
        }
    }
    let new = recording_rows(mtg_rows, links);
    let merged = append_events(
        table_maps(baseline),
        &new,
        &["録画UUID"],
        "開催日",
        "1970-01-01",
    );
    let merged = correct_sheet_links(enrich_meetings(merged, &new), &new);
    (to_table(&baseline.cols, &merged), plain)
}

/// CS_MTG結び付け待ち
pub fn build_waiting(waiting: &[Row]) -> Table {
    let cols: Vec<String> = WAIT_COLS.iter().map(|c| c.to_string()).collect();
    let rows = waiting
        .iter()
        .map(|r| {
            cols.iter()
                .map(|c| cell(r.cells.get(c).map(py_flat).unwrap_or_default()))
                .collect()
        })
        .collect();
    Table { cols, rows }
}

// ------------------------------------------------------------------ 担当交代

static LM_DEAL_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"^(サブスク継続|深耕|求人追加|再契約|新規|継続|オプション|年契約|AirWork広告運用|AW広告運用|一次対応|追加|紹介)[①-⑳0-9]*$",
    )
});
static LM_BRACKETS: LazyLock<Regex> = LazyLock::new(|| rx(r"[【】\[\]『』「」《》〈〉]"));
static LM_PUNCT: LazyLock<Regex> =
    LazyLock::new(|| rx(r"[\s・,，.。:：;；/／\\\-−—ー_＿#＃*＊&＋+~〜!！?？'’`]"));
static LM_SPLIT: LazyLock<Regex> = LazyLock::new(|| rx(r"[＿_]"));
const LM_CORP: [&str; 22] = [
    "特定非営利活動法人",
    "一般社団法人",
    "公益社団法人",
    "一般財団法人",
    "公益財団法人",
    "社会福祉法人",
    "医療法人社団",
    "医療法人財団",
    "医療法人",
    "学校法人",
    "宗教法人",
    "協同組合",
    "農業協同組合",
    "生活協同組合",
    "株式会社",
    "有限会社",
    "合同会社",
    "合資会社",
    "合名会社",
    "(株)",
    "(有)",
    "(同)",
];

fn lm_base(x: &str) -> String {
    let t = super::super::mail::text::nfkc(x);
    let t = LM_BRACKETS.replace_all(&t, " ").into_owned();
    t.replace(['”', '“', '"'], " ")
}

/// 取引名 → 事業所まで含めた鍵 (Python の `link_meetings.deal_keys(...)[0]`)
pub fn deal_key(name: &str) -> String {
    let b = lm_base(name);
    let mut parts: Vec<&str> = LM_SPLIT
        .split(&b)
        .filter(|p| !p.trim().is_empty())
        .collect();
    parts.retain(|p| !LM_DEAL_PREFIX.is_match(p.trim()));
    let core = if parts.is_empty() {
        b.clone()
    } else {
        parts.concat()
    };
    let mut t = lm_base(&core);
    for c in LM_CORP {
        t = t.replace(c, "");
    }
    LM_PUNCT.replace_all(&t, "").trim().to_string()
}

fn to_date(x: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(&head10(x), "%Y-%m-%d").ok()
}

const BULK: [&str; 7] = [
    "CRM_UI_BULK_ACTION",
    "BULK_ACTION",
    "IMPORT",
    "MIGRATION",
    "AUTOMATION_PLATFORM",
    "CLONE_OBJECTS",
    "MERGE_OBJECTS",
];

/// 担当の区間 (Python の `owner_spans`、同じ日はその日の最後)。(since, owner_id)
fn owner_spans(hist: &[Value], exclude_bulk: bool) -> Vec<(String, String)> {
    let mut rows: Vec<&Value> = hist
        .iter()
        .filter(|h| !s(h, "value").trim().is_empty())
        .filter(|h| !(exclude_bulk && BULK.contains(&s(h, "sourceType").as_str())))
        .collect();
    rows.sort_by_key(|h| s(h, "timestamp"));
    let mut by_day: Vec<(String, &Value)> = Vec::new();
    for h in rows {
        let ts = s(h, "timestamp");
        let day = head10(&ts);
        match by_day.iter_mut().find(|(d, _)| *d == day) {
            Some(slot) => {
                if ts >= s(slot.1, "timestamp") {
                    slot.1 = h;
                }
            }
            None => by_day.push((day, h)),
        }
    }
    by_day.sort_by(|a, b| a.0.cmp(&b.0));
    let mut spans: Vec<(String, String)> = Vec::new();
    for (_, h) in by_day {
        let v = s(h, "value").trim().to_string();
        if spans.last().is_some_and(|x| x.1 == v) {
            continue;
        }
        spans.push((s(h, "timestamp"), v));
    }
    spans
}

fn chain_alive_through(ids: &[String], deals: &Map<String, Value>, until: NaiveDate) -> bool {
    for did in ids {
        let empty = json!({});
        let d = deals.get(did).unwrap_or(&empty);
        let created = to_date(&s(d, "createdate"));
        let closed = to_date(&s(d, "closedate"));
        if created.is_some_and(|c| c > until) {
            continue;
        }
        if closed.is_none_or(|c| c >= until) {
            return true;
        }
    }
    false
}

fn window_stats(days: &[NaiveDate], lo: NaiveDate, hi: NaiveDate) -> Value {
    let mut xs: Vec<NaiveDate> = days
        .iter()
        .copied()
        .filter(|d| lo <= *d && *d < hi)
        .collect();
    xs.sort();
    let mut out = Map::new();
    out.insert("n".into(), json!(xs.len()));
    out.insert(
        "first".into(),
        json!(xs.first().map(|d| d.to_string()).unwrap_or_default()),
    );
    out.insert(
        "last".into(),
        json!(xs.last().map(|d| d.to_string()).unwrap_or_default()),
    );
    out.insert("mean_interval".into(), Value::Null);
    out.insert("median_interval".into(), Value::Null);
    if xs.len() >= 2 {
        let gaps: Vec<f64> = xs
            .windows(2)
            .map(|w| (w[1] - w[0]).num_days() as f64)
            .collect();
        let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
        let mut g = gaps;
        g.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        // statistics.median: 件数が奇数なら元の値 (日数の整数)、偶数なら 2 つの平均 (小数)
        let med = if g.len() % 2 == 1 {
            json!(g[g.len() / 2] as i64)
        } else {
            json!(round1((g[g.len() / 2 - 1] + g[g.len() / 2]) / 2.0))
        };
        out.insert("mean_interval".into(), json!(round1(mean)));
        out.insert("median_interval".into(), med);
    }
    Value::Object(out)
}

/// Python の `round(x, 1)` (2 進の値をそのまま 10 進にして、ちょうど半分なら偶数へ)
fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

/// 担当交代の 1 件 (Python の `analyze_handover_reality` の rows の 1 行。通話の数は数えない)
#[derive(Debug, Clone, serde::Serialize)]
pub struct Handover {
    pub customer_key: String,
    pub dealname: String,
    pub deal_ids: Vec<String>,
    pub handover_at: String,
    pub from: String,
    pub to: String,
    pub to_archived: bool,
    pub prev_mtgs: usize,
    pub next_mtgs: usize,
    pub record_gap_days: Option<i64>,
    pub reflected_in_hubspot: String,
    pub judgeable: String,
    pub chain_alive_after: bool,
    pub mtg_before: Value,
    pub mtg_after: Value,
}

/// 担当交代 (Python の `fill_from_sheet.handover` + `analyze_handover_reality`)。
/// `merged_mtg` は前回の CS_MTG の行 + 今回の MTG のうち `since` 以降の新しい行
pub fn handovers(
    owner_history: &Value,
    merged_mtg: &[Map<String, Value>],
    ledger_hosts: &HashMap<String, String>,
) -> (Vec<Handover>, usize) {
    let empty = Map::new();
    let owners = owner_history
        .get("owners")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let deals = owner_history
        .get("deals")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let history = owner_history
        .get("history")
        .and_then(Value::as_object)
        .unwrap_or(&empty);

    // 名前 → メール (姓名の両方の並び)
    let mut names: HashMap<String, BTreeSet<String>> = HashMap::new();
    for o in owners.values() {
        let (name, mail) = (s(o, "name"), s(o, "email"));
        if name.is_empty() || mail.is_empty() {
            continue;
        }
        let parts: Vec<&str> = name.split_whitespace().collect();
        let rev: Vec<&str> = parts.iter().rev().copied().collect();
        for alias in [parts.concat(), rev.concat()] {
            names.entry(alias).or_default().insert(mail.to_lowercase());
        }
    }
    // 取引を顧客にまとめる
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    let mut gpos: HashMap<String, usize> = HashMap::new();
    for (did, d) in deals {
        let name = s(d, "dealname");
        let mut key = deal_key(&name);
        if key.is_empty() {
            key = if name.is_empty() { did.clone() } else { name };
        }
        let i = *gpos.entry(key.clone()).or_insert_with(|| {
            groups.push((key.clone(), Vec::new()));
            groups.len() - 1
        });
        groups[i].1.push(did.clone());
    }
    let d2key: HashMap<&str, &str> = groups
        .iter()
        .flat_map(|(k, ids)| ids.iter().map(move |d| (d.as_str(), k.as_str())))
        .collect();
    static WS: LazyLock<Regex> = LazyLock::new(|| rx(r"\s"));
    let host_names = |r: &Map<String, Value>| -> BTreeSet<String> {
        names
            .get(WS.replace_all(&get(r, "ホスト氏名"), "").as_ref())
            .cloned()
            .unwrap_or_default()
    };
    let mut unresolved: HashSet<Option<&str>> = HashSet::new();
    for row in merged_mtg {
        let uuid = get(row, "録画UUID");
        if !ledger_hosts.contains_key(&uuid) && host_names(row).len() != 1 {
            unresolved.insert(d2key.get(get(row, "deal_id").as_str()).copied());
        }
    }
    // 録画 → (取引, 日, ホストのメール, 確度)
    let mut links: Map<String, Value> = Map::new();
    let mut ambiguous = 0;
    for (n, row) in merged_mtg.iter().enumerate() {
        let did = get(row, "deal_id");
        if unresolved.contains(&d2key.get(did.as_str()).copied()) {
            ambiguous += 1;
            continue;
        }
        let uuid = get(row, "録画UUID");
        let mails: BTreeSet<String> = match ledger_hosts.get(&uuid).filter(|m| !m.is_empty()) {
            Some(m) => [m.to_lowercase()].into(),
            None => host_names(row),
        };
        if mails.len() != 1 {
            ambiguous += 1;
            continue;
        }
        let key = if uuid.is_empty() {
            format!("blank-{n}")
        } else {
            uuid
        };
        let conf = get(row, "確度");
        links.insert(
            key,
            json!({"deal_id": did, "date": get(row, "開催日"), "host_email": mails.into_iter().next(),
                   "confidence": if conf.is_empty() { "中".to_string() } else { conf }}),
        );
    }

    // analyze_handover_reality
    let mut mail2owner: HashMap<String, String> = HashMap::new();
    for (oid, o) in owners {
        let m = s(o, "email");
        if !m.is_empty() {
            mail2owner.insert(m.to_lowercase(), oid.clone());
        }
    }
    let who = |mail: &str| -> String {
        match mail2owner.get(&mail.to_lowercase()) {
            Some(oid) => s(&owners[oid], "name"),
            None if mail.is_empty() => "(不明)".into(),
            None => mail.to_string(),
        }
    };
    let archived = |mail: &str| -> bool {
        mail2owner
            .get(&mail.to_lowercase())
            .is_some_and(|oid| owners[oid].get("archived").and_then(Value::as_bool) == Some(true))
    };
    let mut order: Vec<&str> = Vec::new();
    let mut mtg_rows: HashMap<&str, Vec<(NaiveDate, String)>> = HashMap::new();
    for v in links.values() {
        if !["高", "中"].contains(&s(v, "confidence").as_str()) {
            continue;
        }
        let Some(k) = d2key.get(s(v, "deal_id").as_str()).copied() else {
            continue;
        };
        let Some(d) = to_date(&s(v, "date")) else {
            continue;
        };
        if !mtg_rows.contains_key(k) {
            order.push(k);
        }
        mtg_rows
            .entry(k)
            .or_default()
            .push((d, s(v, "host_email").to_lowercase()));
    }
    let all_days: Vec<NaiveDate> = mtg_rows.values().flatten().map(|(d, _)| *d).collect();
    let (lo, hi) = (
        all_days.iter().min().copied(),
        all_days.iter().max().copied(),
    );
    let w = chrono::Duration::days(90);
    let mut rec_changes: HashMap<&str, Vec<(NaiveDate, String)>> = HashMap::new();
    let mut rec_changes_all: HashMap<&str, Vec<(NaiveDate, String)>> = HashMap::new();
    for (did, h) in history {
        let Some(k) = d2key.get(did.as_str()).copied() else {
            continue;
        };
        let rows: Vec<Value> = h
            .get("consultant")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (since, oid) in owner_spans(&rows, true) {
            if let Some(d) = to_date(&since) {
                rec_changes.entry(k).or_default().push((d, oid));
            }
        }
        for (since, oid) in owner_spans(&rows, false) {
            if let Some(d) = to_date(&since) {
                rec_changes_all.entry(k).or_default().push((d, oid));
            }
        }
    }
    let gmap: HashMap<&str, &Vec<String>> = groups.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let mut out = Vec::new();
    for key in order {
        let rec = &mtg_rows[key];
        let mut sorted = rec.clone();
        sorted.sort();
        let mut runs: Vec<(String, Vec<NaiveDate>)> = Vec::new();
        for (d, h) in sorted {
            match runs.last_mut() {
                Some(r) if r.0 == h => r.1.push(d),
                _ => runs.push((h, vec![d])),
            }
        }
        // 代理出席 (前後が同じホストに戻る短い並び) を畳む
        loop {
            let mut changed = false;
            for i in 1..runs.len().saturating_sub(1) {
                if runs[i].1.len() < 2 && runs[i - 1].0 == runs[i + 1].0 {
                    let mut dates = runs[i - 1].1.clone();
                    dates.extend(runs[i + 1].1.iter().copied());
                    dates.sort();
                    let merged = (runs[i - 1].0.clone(), dates);
                    runs.splice(i - 1..i + 2, [merged]);
                    changed = true;
                    break;
                }
            }
            if !changed {
                break;
            }
        }
        if runs.len() < 2 {
            continue;
        }
        let ids = gmap[key];
        let days: Vec<NaiveDate> = rec.iter().map(|(d, _)| *d).collect();
        for pair in runs.windows(2) {
            let (prev, cur) = (&pair[0], &pair[1]);
            let t = cur.1[0];
            let alive = chain_alive_through(ids, deals, t + w);
            let oid = mail2owner.get(&cur.0).cloned();
            let judge = if oid.is_none() {
                "判定できない(新ホストが名簿に居ない)"
            } else if cur.1.len() < 2 {
                "判定できない(新ホストのMTGが1回だけ)"
            } else {
                "判定できる"
            };
            let same: Vec<NaiveDate> = rec_changes
                .get(key)
                .into_iter()
                .flatten()
                .filter(|(_, o)| oid.as_deref() == Some(o.as_str()))
                .map(|(d, _)| *d)
                .collect();
            let same_all = rec_changes_all
                .get(key)
                .into_iter()
                .flatten()
                .any(|(_, o)| oid.as_deref() == Some(o.as_str()));
            let (mut lag, mut reflected) = (None, "反映なし");
            if !same.is_empty() {
                // 同じ近さなら早い日 (取引の並びに左右されないように)
                let best = same
                    .iter()
                    .copied()
                    .min_by_key(|d| ((*d - t).num_days().abs(), *d))
                    .expect("空でない");
                lag = Some((best - t).num_days());
                reflected = "人の操作で反映";
            } else if same_all {
                reflected = "一括操作でだけ反映";
            }
            let evaluable = lo.is_some_and(|l| t - w >= l) && hi.is_some_and(|h| t + w <= h);
            out.push(Handover {
                customer_key: key.to_string(),
                dealname: deals
                    .get(&ids[0])
                    .map(|d| s(d, "dealname"))
                    .unwrap_or_default(),
                deal_ids: ids.clone(),
                handover_at: t.to_string(),
                from: who(&prev.0),
                to: who(&cur.0),
                to_archived: archived(&cur.0),
                prev_mtgs: prev.1.len(),
                next_mtgs: cur.1.len(),
                record_gap_days: lag,
                reflected_in_hubspot: reflected.to_string(),
                judgeable: judge.to_string(),
                chain_alive_after: alive,
                mtg_before: if evaluable {
                    window_stats(&days, t - w, t)
                } else {
                    Value::Null
                },
                mtg_after: if evaluable {
                    window_stats(&days, t, t + w)
                } else {
                    Value::Null
                },
            });
        }
    }
    (out, ambiguous)
}

/// CS_担当交代 (Python の `sections.load_handover` + `_explode` + `append_events`)
pub fn build_handover(baseline: &Table, rows: &[Handover], since: &str) -> Table {
    let mut order: Vec<String> = Vec::new();
    let mut by_deal: HashMap<String, Vec<Map<String, Value>>> = HashMap::new();
    for r in rows {
        for did in &r.deal_ids {
            let mut m = Map::new();
            m.insert("date".into(), json!(r.handover_at));
            m.insert("from".into(), json!(r.from));
            m.insert("to".into(), json!(r.to));
            m.insert("to_retired".into(), json!(r.to_archived));
            m.insert("reflected".into(), json!(r.reflected_in_hubspot));
            m.insert("record_gap_days".into(), json!(r.record_gap_days));
            m.insert("mtg_before".into(), r.mtg_before.clone());
            m.insert("mtg_after".into(), r.mtg_after.clone());
            m.insert("call_before".into(), Value::Null);
            m.insert("call_after".into(), Value::Null);
            m.insert("customer_key".into(), json!(r.customer_key));
            if !by_deal.contains_key(did) {
                order.push(did.clone());
            }
            by_deal.entry(did.clone()).or_default().push(m);
        }
    }
    let mut new = Vec::new();
    for did in order {
        for mut m in by_deal.remove(&did).unwrap_or_default() {
            m.insert("deal_id".into(), json!(did));
            new.push(m);
        }
    }
    let merged = append_events(
        table_maps(baseline),
        &new,
        &["deal_id", "date", "from", "to"],
        "date",
        since,
    );
    to_table(&baseline.cols, &merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_round() {
        assert_eq!(
            deal_key("継続_テスト運輸株式会社＿東京営業所"),
            "テスト運輸東京営業所"
        );
        assert_eq!(deal_key("紹介＿テスト運輸株式会社"), "テスト運輸");
        assert_eq!(deal_key("紹介料＿テスト運輸株式会社"), "紹介料テスト運輸");
        assert_eq!(round1(2.25), 2.2);
        assert_eq!(round1(2.35), 2.4);
    }
}
