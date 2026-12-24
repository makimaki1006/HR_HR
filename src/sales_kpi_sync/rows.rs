//! 営業KPI の日次同期: シートに書く行を組み立てる (純粋な関数。I/O なし)。
//!
//! 元は非公開リポジトリの Python `scripts/sales_kpi/sync_daily.py`。数え方・列・並びはそれと同じにする
//! (画面 `handlers::sales_kpi` はこのシートを読む)。仕分け (`classify`) は画面側の関数をそのまま使う。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use chrono::{Datelike, Duration, NaiveDate};
use regex::Regex;
use serde_json::{json, Value};

use crate::handlers::call_quality::sheets::SheetData;
use crate::handlers::sales_kpi::{classify, deals_of, Deal, ST_APO, ST_APO_BPO};

/// シートの 1 行。数は数のまま、文字は文字のまま書く (RAW)。
pub type Row = Vec<Value>;

pub fn text(s: impl Into<String>) -> Value {
    Value::String(s.into())
}

pub fn num(n: i64) -> Value {
    json!(n)
}

/// セルの値を、シートから読み直したときと同じ文字にする (数は 10 進、空は空文字)。
pub fn cell_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

/// 読んだ表 (見出し + 行) を `SheetData` にする。足りない列は空で埋める。
pub fn sheet_data(header: &[String], rows: &[Vec<String>]) -> SheetData {
    SheetData {
        header: header.to_vec(),
        rows: rows
            .iter()
            .map(|r| {
                let mut r: Vec<Arc<str>> = r.iter().map(|c| Arc::<str>::from(c.as_str())).collect();
                r.resize(header.len().max(r.len()), Arc::from(""));
                r
            })
            .collect(),
        fetched_at: Instant::now(),
    }
}

/// 書いた行を、読み直したときの形 (`SheetData`) にする。
pub fn sheet_of_rows(header: &[&str], rows: &[Row]) -> SheetData {
    let header: Vec<String> = header.iter().map(|s| s.to_string()).collect();
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|r| r.iter().map(cell_text).collect())
        .collect();
    sheet_data(&header, &rows)
}

/// `str(text).replace(",", "").strip()` を整数に。読めなければ 0 (Python `num_of`)。
pub fn num_of(s: &str) -> i64 {
    let t = s.replace(',', "");
    let t = t.trim();
    if t.is_empty() {
        return 0;
    }
    t.parse::<i64>().unwrap_or(0)
}

// ---------------------------------------------------------------- 追記 (キーで差し替え)

fn key_of(row: &[Value], keys: &[usize]) -> Vec<String> {
    keys.iter()
        .map(|&i| row.get(i).map(cell_text).unwrap_or_default())
        .collect()
}

/// 既存の行に新しい行を重ねる。キー列が同じ行は新しい方に差し替え、キー順に並べる (Python `merge_rows`)。
/// 新しい行どうしでキーが同じものは両方残す (Python と同じ)。並べ替えは安定。
pub fn merge_rows(old: Vec<Row>, rows: Vec<Row>, keys: &[usize]) -> Vec<Row> {
    let incoming: BTreeSet<Vec<String>> = rows.iter().map(|r| key_of(r, keys)).collect();
    let mut merged: Vec<Row> = old
        .into_iter()
        .filter(|r| !incoming.contains(&key_of(r, keys)))
        .collect();
    merged.extend(rows);
    merged.sort_by_key(|r| key_of(r, keys));
    merged
}

/// 架電日次の行を、日付が `cutoff` より前のもの (年ごと) と残すものに分ける (Python `split_kaden`)。
pub fn split_kaden(rows: Vec<Row>, cutoff: &str) -> (Vec<Row>, BTreeMap<String, Vec<Row>>) {
    let mut keep = Vec::new();
    let mut old: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for r in rows {
        let day = r.first().map(cell_text).unwrap_or_default();
        if day.as_str() < cutoff {
            let year: String = day.chars().take(4).collect();
            old.entry(year).or_default().push(r);
        } else {
            keep.push(r);
        }
    }
    (keep, old)
}

// ---------------------------------------------------------------- 架電リスト

/// アポ前パイプラインのステージ → 現場の言い方 (Python `KADEN_CLASS`)。ここに無いものは「対象外」。
pub fn kaden_class(stage_id: &str) -> &'static str {
    match stage_id {
        "appointmentscheduled" => "未架電",
        "presentationscheduled" | "decisionmakerboughtin" | "qualifiedtobuy" => "未接触",
        "closedwon" | "122445644" | "122445645" | "1366400580" | "1332175104" | "51997752" => {
            "接触済み"
        }
        _ => "対象外",
    }
}

/// 画面が使う分類の並び (Python `KADEN_CLASS_ORDER`)。
pub const KADEN_CLASS_ORDER: [&str; 4] = ["未架電", "未接触", "接触済み", "対象外"];
pub const KADEN_BASE_CLASSES: [&str; 3] = ["未架電", "未接触", "接触済み"];

/// ステージ ID を分類ごとにまとめる (Python `kaden_stage_classes`)。
pub fn kaden_stage_classes(stage_ids: &[String]) -> BTreeMap<&'static str, Vec<String>> {
    let mut out: BTreeMap<&'static str, Vec<String>> =
        KADEN_CLASS_ORDER.iter().map(|c| (*c, Vec::new())).collect();
    for s in stage_ids {
        out.entry(kaden_class(s)).or_default().push(s.clone());
    }
    out
}

/// 全社の母数と担当者別の合計の差 (Python `report_kaden_gap` の戻り値)。
/// `list_rows` は `[区分, 名前, 分類, 件数]`、`owner_rows` は `[ownerId, 分類, 件数]`。
pub fn kaden_gap(list_rows: &[Row], owner_rows: &[Row]) -> i64 {
    let base = |c: &str| KADEN_BASE_CLASSES.contains(&c);
    let whole: i64 = list_rows
        .iter()
        .filter(|r| {
            r.first().map(cell_text).as_deref() == Some("ステージ")
                && r.get(2).map(cell_text).is_some_and(|c| base(&c))
        })
        .map(|r| num_of(&r.get(3).map(cell_text).unwrap_or_default()))
        .sum();
    let per_owner: i64 = owner_rows
        .iter()
        .filter(|r| r.get(1).map(cell_text).is_some_and(|c| base(&c)))
        .map(|r| num_of(&r.get(2).map(cell_text).unwrap_or_default()))
        .sum();
    whole - per_owner
}

// ---------------------------------------------------------------- リストの在庫

/// (リスト名, パイプライン ID) (Python `LIST_PIPELINES`)。
pub const LIST_PIPELINES: [(&str, &str); 2] = [("リクロジ", "default"), ("大分", "753186575")];
pub const LIST_STOCK_HEADER: [&str; 6] =
    ["リスト", "区分", "内訳", "企業人数", "件数", "担当者名あり"];
pub const LIST_GROUPS_HEADER: [&str; 5] = ["区分", "内訳", "種別", "値", "理由"];
const LIST_GROUP_KINDS: [&str; 2] = ["アクティブ", "保管"];
const LIST_GROUP_MATCH: [&str; 3] = ["ownerId", "名簿チーム", "HubSpotチーム"];
const ROSTER_ALL: &str = "すべて";
pub const STOCK_ALL_BANDS: &str = "すべて";
const STOCK_WEEKLY_KINDS: [&str; 3] = ["全体", "アクティブ", "保管"];

/// 企業人数の帯 (名前, 下限, 上限)。[下限, 上限) (Python `STOCK_BANDS`)。
pub const STOCK_BANDS: [(&str, Option<f64>, Option<f64>); 6] = [
    ("未入力", None, None),
    ("〜49人", None, Some(50.0)),
    ("50〜99人", Some(50.0), Some(100.0)),
    ("100〜299人", Some(100.0), Some(300.0)),
    ("300〜600人", Some(300.0), Some(601.0)),
    ("601人〜", Some(601.0), None),
];

/// 企業人数の値 → 帯の名前。どの帯にも入らなければ None (Python `band_of`)。
pub fn band_of(value: Option<&str>) -> Option<&'static str> {
    let v = match value {
        None => return Some(STOCK_BANDS[0].0),
        Some("") => return Some(STOCK_BANDS[0].0),
        Some(v) => v,
    };
    let n: f64 = v.trim().parse().ok()?;
    STOCK_BANDS[1..]
        .iter()
        .find(|(_, lo, hi)| lo.is_none_or(|lo| n >= lo) && hi.is_none_or(|hi| n < hi))
        .map(|(label, _, _)| *label)
}

const NAME_NG_PARTS: [&str; 5] = ["担当", "不明", "未定", "?", "？"];
const NAME_NG_WORDS: &[&str] = &[
    "なし",
    "無し",
    "いない",
    "不在",
    "未確認",
    "確認中",
    "聞けず",
    "教えてくれず",
    "社長",
    "副社長",
    "会長",
    "代表",
    "代表者",
    "代表取締役",
    "代表取締役社長",
    "代表取締役会長",
    "代表社員",
    "取締役",
    "専務",
    "専務取締役",
    "常務",
    "常務取締役",
    "役員",
    "社長夫人",
    "奥様",
    "店長",
    "副店長",
    "所長",
    "副所長",
    "支店長",
    "工場長",
    "営業所長",
    "センター長",
    "院長",
    "園長",
    "施設長",
    "事務長",
    "部長",
    "課長",
    "係長",
    "主任",
    "支配人",
    "オーナー",
    "マネージャー",
    "総務",
    "総務部",
    "総務課",
    "人事",
    "人事部",
    "人事課",
    "経理",
    "事務",
    "事務員",
    "事務所",
    "本社",
    "本部",
    "受付",
    "窓口",
    "管理部",
    "女性",
    "男性",
    "女",
    "男",
    "様",
    "御中",
    "テスト",
];

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("正規表現"))
}

/// 担当者名の値が「人の名前」か (Python `is_real_name`。規則はそちらのコメントと同じ)。
pub fn is_real_name(value: &str) -> bool {
    static PAREN: OnceLock<Regex> = OnceLock::new();
    static MARKS: OnceLock<Regex> = OnceLock::new();
    static LETTER: OnceLock<Regex> = OnceLock::new();
    let t = value.trim();
    if t.is_empty() || NAME_NG_PARTS.iter().any(|p| t.contains(p)) {
        return false;
    }
    let core = re(&PAREN, r"[（(][^）)]*[）)]").replace_all(t, "");
    let core = re(&MARKS, r"[\s　・、。，．,.\-－―~〜＊*※/／→]+").replace_all(&core, "");
    if core.trim_matches('ー').is_empty() || NAME_NG_WORDS.contains(&core.as_ref()) {
        return false;
    }
    re(
        &LETTER,
        r"[A-Za-zＡ-Ｚａ-ｚ\x{3040}-\x{30FF}\x{4E00}-\x{9FFF}]",
    )
    .is_match(&core)
}

/// リスト区分の 1 つ (区分, 内訳, その人たち)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub kind: String,
    pub label: String,
    pub owners: BTreeSet<String>,
}

/// `KPI営業_リスト区分` の行と `KPI営業_メンバー` の行から区分を作る (Python `list_groups`)。
/// 1 人は 1 つの内訳にしか入れない (ownerId > 名簿チーム > HubSpotチーム、同じ強さはシートの上の行)。
/// 戻り値の 2 つめは、同じ内訳が別の区分にも書かれていた内訳の名前 (警告用)。
pub fn list_groups(groups: &SheetData, members: &[Row]) -> (Vec<Group>, Vec<String>) {
    let mut order: Vec<String> = Vec::new();
    let mut kind_of: HashMap<String, String> = HashMap::new();
    let mut conflicts = Vec::new();
    // (種別の強さ, 行の順, 種別, 値, 内訳)
    let mut rules: Vec<(usize, usize, String, String, String)> = Vec::new();
    for row in &groups.rows {
        let g = |n: &str| groups.get(row, n).trim().to_string();
        let (kind, label, m, value) = (g("区分"), g("内訳"), g("種別"), g("値"));
        let Some(strength) = LIST_GROUP_MATCH.iter().position(|x| *x == m) else {
            continue;
        };
        if !LIST_GROUP_KINDS.contains(&kind.as_str()) || label.is_empty() || value.is_empty() {
            continue;
        }
        match kind_of.get(&label) {
            None => {
                order.push(label.clone());
                kind_of.insert(label.clone(), kind);
            }
            Some(k) if *k != kind => conflicts.push(label.clone()),
            Some(_) => {}
        }
        rules.push((strength, rules.len(), m, value, label));
    }
    rules.sort();
    let mut owners: HashMap<String, BTreeSet<String>> = HashMap::new();
    for m in members {
        let col = |i: usize| m.get(i).map(cell_text).unwrap_or_default();
        let (oid, team, hs_team) = (col(0), col(2), col(4));
        for (_, _, kind, value, label) in &rules {
            let hit = match kind.as_str() {
                "ownerId" => oid == *value,
                "名簿チーム" => {
                    team != "チーム未設定" && (value == ROSTER_ALL || team == *value)
                }
                _ => hs_team == *value,
            };
            if hit {
                owners.entry(label.clone()).or_default().insert(oid.clone());
                break;
            }
        }
    }
    let out = order
        .into_iter()
        .map(|label| Group {
            kind: kind_of[&label].clone(),
            owners: owners.remove(&label).unwrap_or_default(),
            label,
        })
        .collect();
    (out, conflicts)
}

/// リストの取引 1 件。担当者名は「人の名前か」だけを持つ (名前そのものは持たない)。
#[derive(Debug, Clone, PartialEq)]
pub struct ListDeal {
    pub pipeline: String,
    pub owner: String,
    pub headcount: Option<String>,
    pub real_name: bool,
}

/// リスト × 区分 × 企業人数の帯ごとに数える (Python `list_stock_rows`)。
pub fn list_stock_rows(groups: &[Group], deals: &[ListDeal]) -> Vec<Row> {
    let list_of: HashMap<&str, &str> = LIST_PIPELINES.iter().map(|(n, p)| (*p, *n)).collect();
    let mut group_of: HashMap<&str, (&str, &str)> = HashMap::new();
    for g in groups {
        for oid in &g.owners {
            group_of
                .entry(oid.as_str())
                .or_insert((g.kind.as_str(), g.label.as_str()));
        }
    }
    type Key<'a> = (&'a str, &'a str, &'a str, &'a str);
    let mut n: HashMap<Key, i64> = HashMap::new();
    let mut named: HashMap<Key, i64> = HashMap::new();
    for d in deals {
        let Some(name) = list_of.get(d.pipeline.as_str()).copied() else {
            continue;
        };
        let band = band_of(d.headcount.as_deref());
        let mut keys: Vec<(&str, &str, &str)> = vec![(name, "合計", "")];
        if let Some((k, l)) = group_of.get(d.owner.as_str()) {
            keys.push((name, k, l));
        }
        for (a, b, c) in keys {
            for bb in [Some(STOCK_ALL_BANDS), band].into_iter().flatten() {
                *n.entry((a, b, c, bb)).or_default() += 1;
                *named.entry((a, b, c, bb)).or_default() += i64::from(d.real_name);
            }
        }
    }
    let mut rows = Vec::new();
    for (name, _) in LIST_PIPELINES {
        let bands = std::iter::once(STOCK_ALL_BANDS).chain(STOCK_BANDS.iter().map(|b| b.0));
        for band in bands {
            let kinds = std::iter::once(("合計", ""))
                .chain(groups.iter().map(|g| (g.kind.as_str(), g.label.as_str())));
            for (kind, label) in kinds {
                let key = (name, kind, label, band);
                rows.push(vec![
                    text(name),
                    text(kind),
                    text(label),
                    text(band),
                    num(n.get(&key).copied().unwrap_or(0)),
                    num(named.get(&key).copied().unwrap_or(0)),
                ]);
            }
        }
    }
    rows
}

// ---------------------------------------------------------------- 週次

pub const WEEKLY_BASE: [&str; 27] = [
    "週",
    "記録日",
    "週はじまり",
    "母集団",
    "実施",
    "未実施",
    "未処理",
    "これから",
    "要判定",
    "取ったアポ",
    "Cヨミ",
    "BPO母集団",
    "止まっている",
    "アンケート未回収",
    "Cヨミ置きっぱなし",
    "架電リスト手をつけた",
    "架電リスト母数",
    "Zoom架電数",
    "Zoom日数",
    "Zoom集計中",
    "週_母集団",
    "週_実施",
    "週_未実施",
    "週_未処理",
    "週_これから",
    "週_要判定",
    "週_集計中",
];
const WEEK_COLS: [&str; 6] = [
    "週_母集団",
    "週_実施",
    "週_未実施",
    "週_未処理",
    "週_これから",
    "週_要判定",
];

/// 週次シートの列 (Python `WEEKLY_HEADER`)。増やすときは末尾に足す。
pub fn weekly_header() -> Vec<String> {
    let mut h: Vec<String> = WEEKLY_BASE.iter().map(|s| s.to_string()).collect();
    for (name, _) in LIST_PIPELINES {
        for kind in STOCK_WEEKLY_KINDS {
            h.push(format!("リスト_{name}_{kind}"));
        }
    }
    h
}

pub type Cells = BTreeMap<String, Value>;

pub fn at_midnight(d: NaiveDate) -> String {
    format!("{} 00:00", d.format("%Y-%m-%d"))
}

fn month_first(d: NaiveDate) -> NaiveDate {
    d.with_day(1).expect("1 日")
}

fn next_month_first(d: NaiveDate) -> NaiveDate {
    (month_first(d) + Duration::days(40))
        .with_day(1)
        .expect("1 日")
}

fn prev_month_first(d: NaiveDate) -> NaiveDate {
    (month_first(d) - Duration::days(1))
        .with_day(1)
        .expect("1 日")
}

/// `2026-W36`。ISO の週番号と年 (Python `iso_week`)。
pub fn iso_week(d: NaiveDate) -> String {
    let w = d.iso_week();
    format!("{}-W{:02}", w.year(), w.week())
}

pub fn week_start(d: NaiveDate) -> NaiveDate {
    d - Duration::days(i64::from(d.weekday().num_days_from_monday()))
}

fn days_since(text_: &str, today: NaiveDate) -> Option<i64> {
    let day = NaiveDate::parse_from_str(text_.get(..10)?, "%Y-%m-%d").ok()?;
    Some((today - day).num_days())
}

/// その週 (月〜日) の Zoom 架電数と、行があった日数 (Python `zoom_of`)。
pub fn zoom_of(kaden: &SheetData, week_start: NaiveDate) -> (i64, i64) {
    let want: BTreeSet<String> = (0..7)
        .map(|i| {
            (week_start + Duration::days(i))
                .format("%Y-%m-%d")
                .to_string()
        })
        .collect();
    let mut seen = BTreeSet::new();
    let mut total = 0;
    for row in &kaden.rows {
        let day = kaden.get(row, "日付");
        if want.contains(day) {
            seen.insert(day.to_string());
            total += num_of(kaden.get(row, "架電数"));
        }
    }
    (total, seen.len() as i64)
}

/// `KPI営業_メンバー` の `集計対象` が `対象外` の ownerId (Python `excluded_owners`)。
pub fn excluded_owners(member: &SheetData) -> BTreeSet<String> {
    member
        .rows
        .iter()
        .filter(|r| member.get(r, "集計対象") == "対象外")
        .map(|r| member.get(r, "ownerId").to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn drop_excluded(deals: Vec<Deal>, excluded: &BTreeSet<String>) -> Vec<Deal> {
    deals
        .into_iter()
        .filter(|d| !excluded.contains(&d.owner))
        .collect()
}

/// その週 (月曜 0 時〜翌週の月曜 0 時) に商談予定日があるものを仕分ける (Python `week_cells`)。
pub fn week_cells(cutoff: &str, deals: &[Deal], week_start: NaiveDate) -> Cells {
    let lo = at_midnight(week_start);
    let hi = at_midnight(week_start + Duration::days(7));
    let rows: Vec<&Deal> = deals
        .iter()
        .filter(|d| d.scheduled >= lo && d.scheduled < hi)
        .collect();
    let mut kinds: HashMap<&'static str, i64> = HashMap::new();
    for d in &rows {
        *kinds.entry(classify(d, cutoff).0.label()).or_default() += 1;
    }
    let mut cells = Cells::new();
    cells.insert("週_母集団".into(), num(rows.len() as i64));
    for col in &WEEK_COLS[1..] {
        let label = &col["週_".len()..];
        cells.insert(col.to_string(), num(kinds.get(label).copied().unwrap_or(0)));
    }
    cells
}

/// `KPI営業_リスト在庫` から週次の「リスト_」列を作る (Python `stock_weekly_cells`)。
pub fn stock_weekly_cells(stock: &SheetData) -> Cells {
    let mut cells = Cells::new();
    for (name, _) in LIST_PIPELINES {
        let mine: Vec<&Vec<Arc<str>>> = stock
            .rows
            .iter()
            .filter(|r| {
                stock.get(r, "リスト") == name && stock.get(r, "企業人数") == STOCK_ALL_BANDS
            })
            .collect();
        let whole: Vec<i64> = mine
            .iter()
            .filter(|r| stock.get(r, "区分") == "合計")
            .map(|r| num_of(stock.get(r, "件数")))
            .collect();
        for kind in STOCK_WEEKLY_KINDS {
            let key = format!("リスト_{name}_{kind}");
            let v = if whole.is_empty() {
                text("")
            } else if kind == "全体" {
                num(whole[0])
            } else {
                num(mine
                    .iter()
                    .filter(|r| stock.get(r, "区分") == kind)
                    .map(|r| num_of(stock.get(r, "件数")))
                    .sum())
            };
            cells.insert(key, v);
        }
    }
    cells
}

/// 週次の材料 (どれもシートの形)。
pub struct WeeklyInputs<'a> {
    pub deals: &'a SheetData,
    pub apo: &'a SheetData,
    pub cyomi: &'a SheetData,
    pub kaden: &'a SheetData,
    pub kaden_list: &'a SheetData,
    pub member: &'a SheetData,
    pub list_stock: &'a SheetData,
}

/// その週の状態を「列名 → 値」で返す (Python `weekly_cells`)。
pub fn weekly_cells(today: NaiveDate, inp: &WeeklyInputs) -> Cells {
    let excluded = excluded_owners(inp.member);
    let deals = drop_excluded(deals_of(inp.deals), &excluded);
    let apo = drop_excluded(deals_of(inp.apo), &excluded);
    let cyomi = drop_excluded(deals_of(inp.cyomi), &excluded);

    let cutoff = at_midnight(today);
    let month_lo = at_midnight(month_first(today));
    let month_hi = at_midnight(next_month_first(today));
    let prev_month_lo = at_midnight(prev_month_first(today));
    let wk = week_start(today);
    let week_lo = at_midnight(wk);
    let next_hi = at_midnight(wk + Duration::days(14));
    let stale_from = at_midnight(today - Duration::days(crate::handlers::sales_kpi::STALE_DAYS));

    let month: Vec<&Deal> = deals
        .iter()
        .filter(|d| d.scheduled >= month_lo && d.scheduled < month_hi)
        .collect();
    let mut kinds: HashMap<&'static str, i64> = HashMap::new();
    for d in &month {
        *kinds.entry(classify(d, &cutoff).0.label()).or_default() += 1;
    }
    let k = |l: &str| num(kinds.get(l).copied().unwrap_or(0));

    let stale = deals
        .iter()
        .filter(|d| {
            (d.stage == ST_APO || d.stage == ST_APO_BPO)
                && d.scheduled >= stale_from
                && d.scheduled < cutoff
        })
        .count();
    let anq_missing = deals
        .iter()
        .filter(|d| {
            d.scheduled >= week_lo
                && d.scheduled < next_hi
                && d.scheduled >= cutoff
                && !d.has_survey
        })
        .count();
    let cyomi_stale = cyomi
        .iter()
        .filter(|d| {
            days_since(&d.entered_c, today)
                .is_some_and(|n| n >= crate::handlers::sales_kpi::CYOMI_STALE_DAYS)
        })
        .count();

    let mut cls: HashMap<String, i64> = HashMap::new();
    for r in &inp.kaden_list.rows {
        if inp.kaden_list.get(r, "区分") == "ステージ" {
            *cls.entry(inp.kaden_list.get(r, "分類").to_string())
                .or_default() += num_of(inp.kaden_list.get(r, "件数"));
        }
    }
    let c = |l: &str| cls.get(l).copied().unwrap_or(0);
    let kaden_base = c("未架電") + c("未接触") + c("接触済み");
    let kaden_called = c("未接触") + c("接触済み");

    let (zoom_called, zoom_days) = zoom_of(inp.kaden, wk);
    let partial = today < wk + Duration::days(7);
    let open = if partial { "集計中" } else { "確定" };
    let bpo = month
        .iter()
        .filter(|d| crate::handlers::sales_kpi::is_bpo(d, &prev_month_lo, &month_hi))
        .count();

    let mut cells = Cells::new();
    let mut put = |k: &str, v: Value| {
        cells.insert(k.to_string(), v);
    };
    put("週", text(iso_week(wk)));
    put("記録日", text(today.format("%Y-%m-%d").to_string()));
    put("週はじまり", text(wk.format("%Y-%m-%d").to_string()));
    put("母集団", num(month.len() as i64));
    for l in ["実施", "未実施", "未処理", "これから", "要判定"] {
        put(l, k(l));
    }
    put("取ったアポ", num(apo.len() as i64));
    put("Cヨミ", num(cyomi.len() as i64));
    put("BPO母集団", num(bpo as i64));
    put("止まっている", num(stale as i64));
    put("アンケート未回収", num(anq_missing as i64));
    put("Cヨミ置きっぱなし", num(cyomi_stale as i64));
    put("架電リスト手をつけた", num(kaden_called));
    put("架電リスト母数", num(kaden_base));
    put(
        "Zoom架電数",
        if zoom_days > 0 {
            num(zoom_called)
        } else {
            text("")
        },
    );
    put("Zoom日数", num(zoom_days));
    put("Zoom集計中", text(open));
    put("週_集計中", text(open));
    cells.extend(week_cells(&cutoff, &deals, wk));
    cells.extend(stock_weekly_cells(inp.list_stock));
    cells
}

/// 週次に書く行。今週の 1 行と、先週の行があれば架電と「週_」の列を入れ直した行 (Python `sync_weekly`)。
/// `weekly` は今の週次シート。戻り値の 2 つめは先週を入れ直したか。
///
/// `redo_weeks` は架電を取り直した日を含む週の月曜。先週より前の週は、行があれば Zoom の 3 列だけを
/// 入れ直す (Python には無い。止まっていた日を後から埋めたとき、古い週の数が少ないまま残らないように)。
pub fn weekly_rows(
    today: NaiveDate,
    inp: &WeeklyInputs,
    weekly: &SheetData,
    redo_weeks: &BTreeSet<NaiveDate>,
) -> (Vec<Row>, bool) {
    let header = weekly_header();
    let cells = weekly_cells(today, inp);
    let line = |c: &Cells| -> Row {
        header
            .iter()
            .map(|h| c.get(h).cloned().unwrap_or_else(|| text("")))
            .collect()
    };
    let mut rows = vec![line(&cells)];
    let wk = week_start(today);
    let prev_wk = wk - Duration::days(7);
    let cutoff = at_midnight(today);
    let mut refilled = false;
    if !weekly.header.is_empty() {
        let excluded = excluded_owners(inp.member);
        let deals = drop_excluded(deals_of(inp.deals), &excluded);
        let (called, days) = zoom_of(inp.kaden, prev_wk);
        let open = if today < prev_wk + Duration::days(7) {
            "集計中"
        } else {
            "確定"
        };
        let prev_week = week_cells(&cutoff, &deals, prev_wk);
        if let Some(old) = weekly
            .rows
            .iter()
            .find(|r| weekly.get(r, "週") == iso_week(prev_wk))
        {
            let mut c: Cells = weekly
                .header
                .iter()
                .enumerate()
                .map(|(i, h)| {
                    (
                        h.trim().to_string(),
                        text(old.get(i).map(|s| s.to_string()).unwrap_or_default()),
                    )
                })
                .collect();
            c.insert(
                "Zoom架電数".into(),
                if days > 0 { num(called) } else { text("") },
            );
            c.insert("Zoom日数".into(), num(days));
            c.insert("Zoom集計中".into(), text(open));
            c.extend(prev_week);
            c.insert("週_集計中".into(), text(open));
            rows.push(line(&c));
            refilled = true;
        }
        for &w in redo_weeks.iter().filter(|w| **w < prev_wk) {
            let Some(old) = weekly
                .rows
                .iter()
                .find(|r| weekly.get(r, "週") == iso_week(w))
            else {
                continue;
            };
            let mut c: Cells = weekly
                .header
                .iter()
                .enumerate()
                .map(|(i, h)| {
                    (
                        h.trim().to_string(),
                        text(old.get(i).map(|s| s.to_string()).unwrap_or_default()),
                    )
                })
                .collect();
            let (called, days) = zoom_of(inp.kaden, w);
            c.insert(
                "Zoom架電数".into(),
                if days > 0 { num(called) } else { text("") },
            );
            c.insert("Zoom日数".into(), num(days));
            c.insert("Zoom集計中".into(), text("確定"));
            rows.push(line(&c));
        }
    }
    (rows, refilled)
}

/// 架電を取り直す日 (今日は含めない)。直近 `window` 日のうち、
/// - 取った記録が無い日、または最後に取ったのが翌日の 6:00 より前 (その日の途中の数のまま) の日
/// - 平日 (月〜金) なのに架電日次に 1 行も無い日
///
/// `fetched` は日 → 最後に取った時刻 (`yyyy-MM-dd HH:mm`、`KPI営業_架電の取得`)。
/// 6:00 は朝の便 (6:30) の前で、前日の分を取り終えたとみなす境目 (Claude の案)。
pub fn kaden_redo_days(
    today: NaiveDate,
    window: i64,
    fetched: &BTreeMap<NaiveDate, String>,
    present: &BTreeSet<NaiveDate>,
) -> Vec<NaiveDate> {
    (1..=window.max(0))
        .rev()
        .map(|i| today - Duration::days(i))
        .filter(|d| {
            let settled = format!("{} 06:00", (*d + Duration::days(1)).format("%Y-%m-%d"));
            let complete = fetched
                .get(d)
                .is_some_and(|at| at.as_str() >= settled.as_str());
            let weekday = d.weekday().num_days_from_monday() < 5;
            !complete || (weekday && !present.contains(d))
        })
        .collect()
}

/// 前から持っている表を読んだ行数が、前回書いた行数より大きく減っていないか。
/// 前回が 20 行以上で、1 割より多く減っていたら `Some(理由)` (書かずに止める)。
pub fn shrank(name: &str, read: usize, recorded: Option<usize>) -> Option<String> {
    let r = recorded?;
    (r >= 20 && read * 10 < r * 9).then(|| {
        format!("{name} が前回書いた {r} 行から {read} 行に減っています。書かずに止めます (版の履歴を確かめる)")
    })
}

/// 作り直せない表 (週次) 用。前回書いた行数より 1 行でも減っていたら `Some(理由)`。
pub fn shrank_any(name: &str, read: usize, recorded: Option<usize>) -> Option<String> {
    let r = recorded?;
    (read < r).then(|| {
        format!("{name} が前回書いた {r} 行から {read} 行に減っています。書かずに止めます (版の履歴を確かめる)")
    })
}

/// 架電日次を取り直した日に、Zoom のメールが空の行が前より増えていないか。
/// 辞めた人 (Zoom で無効) のメールが引けなくなると、前の行 (メールあり) と新しい行 (メール空) が
/// 別の行として並び、その人の架電が二重に数えられる。増えた日を注意として返す (止めない)。
pub fn blank_mail_increase(old: &[Row], new: &[Row]) -> Vec<String> {
    let count = |rows: &[Row]| {
        let mut m: BTreeMap<String, usize> = BTreeMap::new();
        for r in rows {
            let day = r.first().map(cell_text).unwrap_or_default();
            let mail = r.get(2).map(cell_text).unwrap_or_default();
            if mail.trim().is_empty() {
                *m.entry(day.trim().to_string()).or_default() += 1;
            }
        }
        m
    };
    let (before, after) = (count(old), count(new));
    let days: Vec<String> = after
        .iter()
        .filter_map(|(day, n)| {
            let b = before.get(day).copied().unwrap_or(0);
            (*n > b).then(|| format!("{day} ({b}→{n} 行)"))
        })
        .collect();
    if days.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "架電日次でメールが空の行が増えた日があります: {}。辞めた人の架電が二重に数えられていないかを確かめる",
        days.join("、")
    )]
}

/// 書く前の確かめ (Python `verify_sheets.py` から移したもの)。止めずに注意として残す。
pub struct Sanity<'a> {
    pub deals: &'a [Row],
    pub kaden: &'a [Row],
    pub weekly: &'a [Row],
    pub members: &'a [Row],
    pub owner_rows: &'a [Row],
    pub exclusions: &'a SheetData,
}

pub fn sanity_warnings(s: &Sanity, deal_header: &[&str], member_header: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let col = |h: &[&str], name: &str| h.iter().position(|c| *c == name);
    let cell = |r: &Row, i: usize| r.get(i).map(cell_text).unwrap_or_default();
    // 週次: 同じ週の行が複数・週が空
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for r in s.weekly {
        *seen.entry(cell(r, 0).trim().to_string()).or_default() += 1;
    }
    let dup: Vec<&String> = seen
        .iter()
        .filter(|(w, n)| !w.is_empty() && **n > 1)
        .map(|(w, _)| w)
        .collect();
    if !dup.is_empty() {
        out.push(format!(
            "週次に同じ週の行が複数あります: {}",
            dup.iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(n) = seen.get("") {
        out.push(format!("週次の「週」が {n} 行 空です"));
    }
    // 必須の列の空き
    let blanks =
        |rows: &[Row], header: &[&str], cols: &[&str], name: &str, out: &mut Vec<String>| {
            for c in cols {
                if let Some(i) = col(header, c) {
                    let n = rows.iter().filter(|r| cell(r, i).trim().is_empty()).count();
                    if n > 0 {
                        out.push(format!("{name} の「{c}」が {n} 行 空です"));
                    }
                }
            }
        };
    blanks(
        s.deals,
        deal_header,
        &["dealId", "dealstage", "商談予定日時"],
        "商談",
        &mut out,
    );
    blanks(
        s.kaden,
        &[
            "日付",
            "ownerId",
            "Zoomメール",
            "部署",
            "発信",
            "架電数",
            "5分超",
        ],
        &["日付", "発信", "架電数"],
        "架電日次",
        &mut out,
    );
    // 集計除外: 読めない種別・除外の行があるのに対象外が 0 人
    if !s.members.is_empty() {
        let live: Vec<_> = s
            .exclusions
            .rows
            .iter()
            .filter(|r| {
                !s.exclusions.get(r, "種別").trim().is_empty()
                    && !s.exclusions.get(r, "値").trim().is_empty()
            })
            .collect();
        let bad: BTreeSet<String> = live
            .iter()
            .map(|r| s.exclusions.get(r, "種別").trim().to_string())
            .filter(|k| k != "HubSpotチーム" && k != "ownerId")
            .collect();
        if !bad.is_empty() {
            out.push(format!(
                "集計除外に読めない種別があります: {}",
                bad.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        let excluded = col(member_header, "集計対象")
            .map(|i| s.members.iter().filter(|r| cell(r, i) == "対象外").count())
            .unwrap_or(0);
        if !live.is_empty() && excluded == 0 {
            out.push("集計除外の行はあるのに、集計対象外の人が 0 人です (値の書き間違い?)".into());
        }
        // 架電リスト担当別: 氏名の引けない担当者
        let known: BTreeSet<String> = s.members.iter().map(|r| cell(r, 0)).collect();
        let nameless = s
            .owner_rows
            .iter()
            .map(|r| cell(r, 0))
            .filter(|o| !o.is_empty() && !known.contains(o))
            .collect::<BTreeSet<_>>()
            .len();
        if nameless > 0 {
            out.push(format!(
                "架電リスト担当別に、氏名の引けない担当者が {nameless} 人います"
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ymd(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn 取り直す日は_記録が無い日_途中で取った日_行の無い平日() {
        let today = ymd("2026-12-24");
        let days = |f: &BTreeMap<NaiveDate, String>, p: &BTreeSet<NaiveDate>| {
            kaden_redo_days(today, 14, f, p)
                .iter()
                .map(|d| d.format("%m%d").to_string())
                .collect::<Vec<_>>()
        };
        // 記録が無ければ直近 14 日を全部
        assert_eq!(days(&BTreeMap::new(), &BTreeSet::new()).len(), 14);
        // 14 日とも翌朝以降に取っていて、平日は行がある → 取り直さない
        let mut f = BTreeMap::new();
        let mut p = BTreeSet::new();
        for i in 1..=14 {
            let d = today - Duration::days(i);
            f.insert(
                d,
                format!("{} 06:41", (d + Duration::days(1)).format("%Y-%m-%d")),
            );
            p.insert(d);
        }
        assert!(days(&f, &p).is_empty());
        // 12/22 は当日の昼に取ったまま (途中の数)、12/18 は行が無い平日、12/20 (日) は行が無くてよい
        f.insert(ymd("2026-12-22"), "2026-12-22 12:10".into());
        p.remove(&ymd("2026-12-18"));
        p.remove(&ymd("2026-12-20"));
        assert_eq!(days(&f, &p), ["1218", "1222"]);
        // 15 日より前は見ない
        f.remove(&ymd("2026-12-09"));
        assert_eq!(days(&f, &p), ["1218", "1222"]);
    }

    #[test]
    fn 前回より1割より多く減っていたら止める() {
        assert!(shrank("x", 0, None).is_none());
        assert!(shrank("x", 0, Some(19)).is_none());
        assert!(shrank("x", 90, Some(100)).is_none());
        assert!(shrank("x", 89, Some(100)).is_some());
        assert!(shrank("x", 0, Some(3500)).is_some());
        assert!(shrank("x", 3600, Some(3500)).is_none());
        assert!(shrank_any("x", 15, Some(15)).is_none());
        assert!(shrank_any("x", 14, Some(15)).is_some());
        assert!(shrank_any("x", 0, None).is_none());
    }

    #[test]
    fn 名前かどうかは_python_と同じ規則で決める() {
        for (v, want) in [
            ("山田", true),
            ("佐藤社長", true),
            ("鈴木（女性）", true),
            ("ルーカス", true),
            ("John", true),
            ("", false),
            ("担当者", false),
            ("山口（退職）→採用担当", false),
            ("不明", false),
            ("社長", false),
            ("代表取締役", false),
            ("（女性）", false),
            ("ー", false),
            ("。", false),
            ("--", false),
            ("12345", false),
            ("　総務　", false),
        ] {
            assert_eq!(is_real_name(v), want, "{v}");
        }
    }

    #[test]
    fn 企業人数の帯は下限を含み上限を含まない() {
        assert_eq!(band_of(None), Some("未入力"));
        assert_eq!(band_of(Some("")), Some("未入力"));
        assert_eq!(band_of(Some("49")), Some("〜49人"));
        assert_eq!(band_of(Some("50")), Some("50〜99人"));
        assert_eq!(band_of(Some("600.5")), Some("300〜600人"));
        assert_eq!(band_of(Some("601")), Some("601人〜"));
        assert_eq!(band_of(Some("abc")), None);
    }

    #[test]
    fn 同じキーの行は新しい行に差し替え_キー順に並べる() {
        let old = vec![
            vec![text("2026-12-01"), text("a"), text("1")],
            vec![text("2026-12-02"), text("a"), text("2")],
        ];
        let new = vec![vec![text("2026-12-02"), text("a"), num(5)]];
        let got = merge_rows(old, new, &[0, 1]);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1][2], num(5));
    }

    #[test]
    fn 架電日次は古い日を年ごとに分ける() {
        let rows = vec![
            vec![text("2025-12-31")],
            vec![text("2026-08-01")],
            vec![text("2026-12-01")],
        ];
        let (keep, old) = split_kaden(rows, "2026-08-25");
        assert_eq!(keep.len(), 1);
        assert_eq!(old["2025"].len(), 1);
        assert_eq!(old["2026"].len(), 1);
    }

    #[test]
    fn 区分は名指しが名簿チームより強く_合計と区分ごとに数える() {
        let groups = sheet_data(
            &LIST_GROUPS_HEADER
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
            &[
                vec![
                    "アクティブ".into(),
                    "FS".into(),
                    "名簿チーム".into(),
                    "すべて".into(),
                    "".into(),
                ],
                vec![
                    "保管".into(),
                    "保管庫".into(),
                    "ownerId".into(),
                    "2".into(),
                    "".into(),
                ],
            ],
        );
        let member = |id: &str, team: &str| -> Row {
            vec![
                text(id),
                text("x"),
                text(team),
                text(""),
                text(""),
                text("在籍"),
                text("名簿"),
                text("対象"),
            ]
        };
        let members = vec![
            member("1", "Aチーム"),
            member("2", "Aチーム"),
            member("3", "チーム未設定"),
        ];
        let (g, conflicts) = list_groups(&groups, &members);
        assert!(conflicts.is_empty());
        assert_eq!(g[0].owners, BTreeSet::from(["1".to_string()]));
        assert_eq!(g[1].owners, BTreeSet::from(["2".to_string()]));
        let deal = |owner: &str, head: Option<&str>, real: bool| ListDeal {
            pipeline: "default".into(),
            owner: owner.into(),
            headcount: head.map(String::from),
            real_name: real,
        };
        let rows = list_stock_rows(
            &g,
            &[
                deal("1", Some("10"), true),
                deal("2", None, false),
                deal("3", Some("x"), true),
            ],
        );
        let find = |kind: &str, label: &str, band: &str| {
            rows.iter()
                .find(|r| {
                    r[0] == text("リクロジ")
                        && r[1] == text(kind)
                        && r[2] == text(label)
                        && r[3] == text(band)
                })
                .map(|r| (r[4].clone(), r[5].clone()))
                .unwrap()
        };
        assert_eq!(find("合計", "", "すべて"), (num(3), num(2)));
        assert_eq!(find("合計", "", "〜49人"), (num(1), num(1)));
        assert_eq!(find("合計", "", "未入力"), (num(1), num(0)));
        assert_eq!(find("アクティブ", "FS", "すべて"), (num(1), num(1)));
        assert_eq!(find("保管", "保管庫", "すべて"), (num(1), num(0)));
        // リスト 2 つ × 帯 7 つ × (合計 + 区分 2)
        assert_eq!(rows.len(), 2 * 7 * 3);
    }

    #[test]
    fn 週番号は_iso_の年で数える() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        assert_eq!(iso_week(week_start(d)), "2026-W52");
        let d = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        assert_eq!(iso_week(week_start(d)), "2026-W53");
    }
}
