//! 巡回のシートの「修正箇所 一覧」「修正箇所 集計」を作り直す（2026-12-08、recruit-media-pipeline の `fix_list.py`・`sheet_style.py` を移した）。
//!
//! 元にするのは同じシートの一番新しい「巡回 YYYY-MM-DD」（HRハッカー・AirWork、週 1 回）と「ブルル 取得」「アイデム 取得」（毎朝）。
//! 書き換えるのはこの 2 つのタブだけ（ほかのタブは見た目を整えるだけで値は変えない）。
//! 1 件 = 直すところ 1 つ。担当が分からない求人は「（担当なし）」とし、HubSpot への紐付けは求めない（2026-12-08 ユーザー）。
use super::listing_checks as checks;
use crate::handlers::portal_test::google::{GoogleSa, SHEETS_API};
use crate::portal::sheets::{a1, col_letter};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub(super) const LIST_TAB: &str = "修正箇所 一覧";
pub(super) const SUM_TAB: &str = "修正箇所 集計";
pub(super) const BRURU_TAB: &str = "ブルル 取得";
pub(super) const JOBGEAR_TAB: &str = "アイデム 取得";
const WEEK_PREFIX: &str = "巡回 ";
const MEDIA: [&str; 4] = ["HRハッカー", "AirWork", "ブルル", "アイデム"];
/// 巡回のタブで、まだ直っていない（次の週も追いかける）状態。
const OPEN: [&str; 4] = [
    "新しく出た指摘",
    "初回の一覧",
    "未修正",
    "中身が変わったが指摘は残る",
];
const LOGIN_STOP: &str = "ログインで止まっている";
const NO_OWNER: &str = "（担当なし）";
const NOT_COVERED: [(&str, &str); 1] = [("リクロジメディア", "巡回の対象に入っていない")];
const LIST_HEADER: [&str; 17] = [
    "担当",
    "会社名・事業所名",
    "媒体",
    "区分",
    "直すところ（内容）",
    "直した",
    "問題ない",
    "求人ページ",
    "HubSpot",
    "状態",
    "強さ",
    "初めて出た日",
    "求人ID",
    "案件名・題名",
    "メモ",
    "求人の鍵",
    "求人ページのURL",
];
const LIST_WIDTHS: [(&str, i64); 17] = [
    ("担当", 100),
    ("会社名・事業所名", 190),
    ("媒体", 80),
    ("区分", 150),
    ("直すところ（内容）", 400),
    ("求人ページ", 74),
    ("HubSpot", 74),
    ("状態", 110),
    ("強さ", 92),
    ("初めて出た日", 92),
    ("求人ID", 96),
    ("案件名・題名", 220),
    ("直した", 56),
    ("問題ない", 64),
    ("メモ", 200),
    ("求人の鍵", 110),
    ("求人ページのURL", 110),
];
const WEEK_WIDTHS: [(&str, i64); 20] = [
    ("状態", 120),
    ("状態の理由", 200),
    ("媒体", 80),
    ("求人ID", 96),
    ("案件名", 200),
    ("会社名", 180),
    ("担当", 96),
    ("区分", 140),
    ("強さ", 92),
    ("内容", 380),
    ("初めて出た日", 92),
    ("本文が変わった日時", 120),
    ("変わった欄", 120),
    ("変わった中身（前 → 後）", 300),
    ("チェック", 64),
    ("メモ", 200),
    ("求人ページ", 140),
    ("HubSpot", 140),
    ("HubSpot の求人票ID", 110),
    ("巡回の時刻", 120),
];
pub(super) const JOBGEAR_WIDTHS: [(&str, i64); 10] = [
    ("取得日時", 120),
    ("掲載社名", 190),
    ("仕事ID", 110),
    ("状態", 120),
    ("キャッチコピー", 260),
    ("掲載開始", 90),
    ("掲載終了", 90),
    ("担当", 80),
    ("指摘の区分", 180),
    ("指摘の内容", 420),
];
pub(super) const BRURU_WIDTHS: [(&str, i64); 12] = [
    ("取得日時", 120),
    ("事業所名", 190),
    ("求人ID", 90),
    ("状態", 120),
    ("題名", 260),
    ("掲載開始", 90),
    ("掲載終了", 90),
    ("応募数", 60),
    ("公開ページ", 110),
    ("指摘の区分", 180),
    ("指摘の内容", 420),
    ("URL", 140),
];

// 色は紙のレポートに寄せた落ち着いた色だけ。
fn rgb(r: f64, g: f64, b: f64) -> Value {
    json!({"red": r, "green": g, "blue": b})
}
fn head_bg() -> Value {
    rgb(0.925, 0.91, 0.875)
}
fn border() -> Value {
    rgb(0.81, 0.79, 0.74)
}
fn gray() -> Value {
    rgb(0.53, 0.53, 0.53)
}
fn row_new() -> Value {
    rgb(1.0, 0.957, 0.8)
}
fn row_stop() -> Value {
    rgb(0.965, 0.863, 0.847)
}
fn row_done() -> Value {
    rgb(0.902, 0.937, 0.882)
}
fn media_color(m: &str) -> Value {
    match m {
        "HRハッカー" => rgb(0.29, 0.435, 0.54),
        "AirWork" => rgb(0.69, 0.475, 0.227),
        "アイデム" => rgb(0.55, 0.36, 0.45),
        _ => rgb(0.42, 0.557, 0.353),
    }
}

fn sheet_err(e: crate::handlers::portal_test::google::GoogleError) -> String {
    format!("Google シートの呼び出しに失敗 ({e:?})")
}

type Row = HashMap<String, String>;

fn rows_of(values: &[Vec<String>]) -> Vec<Row> {
    let Some(head) = values.first() else {
        return Vec::new();
    };
    values[1..]
        .iter()
        .map(|r| {
            head.iter()
                .enumerate()
                .map(|(i, h)| (h.clone(), r.get(i).cloned().unwrap_or_default()))
                .collect()
        })
        .collect()
}

fn val<'a>(r: &'a Row, k: &str) -> &'a str {
    r.get(k).map_or("", String::as_str)
}

/// 一覧の 1 行（列名 → 値）。
#[derive(Clone, Default)]
struct Item {
    media: String,
    owner: String,
    company: String,
    job_id: String,
    title: String,
    category: String,
    severity: String,
    detail: String,
    status: String,
    first_seen: String,
    /// 巡回のタブに人が書いた「チェック」（記録へ最初の 1 回だけ写す）。
    check: String,
    memo: String,
    page: String,
    hubspot: String,
    /// チェックの記録の鍵（HRハッカー・AirWork は HubSpot の求人票 ID、ブルルは求人 ID、アイデムは仕事 ID）。
    key: String,
    /// 直した / 問題ない / 空。
    state: String,
}

impl Item {
    fn cell(&self, h: &str) -> String {
        let v: &str = match h {
            "担当" => &self.owner,
            "会社名・事業所名" => &self.company,
            "媒体" => &self.media,
            "区分" => &self.category,
            "直すところ（内容）" => &self.detail,
            "求人ページ" => &self.page,
            "HubSpot" => &self.hubspot,
            "状態" => &self.status,
            "強さ" => &self.severity,
            "初めて出た日" => &self.first_seen,
            "求人ID" => &self.job_id,
            "案件名・題名" => &self.title,
            "メモ" => &self.memo,
            "求人の鍵" => &self.key,
            "求人ページのURL" => &self.page,
            _ => "",
        };
        v.to_string()
    }
}

struct Summary {
    cat: BTreeMap<(String, String), i64>,
    owner: BTreeMap<(String, String), i64>,
    status: BTreeMap<String, BTreeMap<String, i64>>,
    /// 媒体ごとの [手つかず, 直した, 問題ない]（一覧の行の数）。
    handled: BTreeMap<String, [i64; 3]>,
    week: Option<String>,
}

/// (一覧の行, エスカレーションの行 [媒体, 会社名, 担当, 内容], 集計)。
fn build(
    week_title: Option<String>,
    week: &[Row],
    bruru: &[Row],
    jobgear: &[Row],
) -> (Vec<Item>, Vec<[String; 4]>, Summary) {
    let mut items = Vec::new();
    let mut esc = Vec::new();
    let mut status: BTreeMap<String, BTreeMap<String, i64>> = MEDIA
        .iter()
        .map(|m| (m.to_string(), BTreeMap::new()))
        .collect();
    for r in week {
        let (m, st) = (val(r, "媒体"), val(r, "状態"));
        let Some(c) = status.get_mut(m) else {
            continue;
        };
        *c.entry(st.to_string()).or_default() += 1;
        if OPEN.contains(&st) {
            let owner = match val(r, "担当") {
                "" => NO_OWNER.to_string(),
                o => o.to_string(),
            };
            items.push(Item {
                media: m.into(),
                owner,
                company: val(r, "会社名").into(),
                job_id: val(r, "求人ID").into(),
                title: val(r, "案件名").into(),
                category: val(r, "区分").into(),
                severity: val(r, "強さ").into(),
                detail: val(r, "内容").into(),
                status: st.into(),
                first_seen: val(r, "初めて出た日").into(),
                check: val(r, "チェック").into(),
                memo: val(r, "メモ").into(),
                page: val(r, "求人ページ").into(),
                hubspot: val(r, "HubSpot").into(),
                key: match val(r, "HubSpot の求人票ID") {
                    "" => {
                        super::listing_checks::listing_id_of(val(r, "HubSpot")).unwrap_or_default()
                    }
                    k => k.to_string(),
                },
                state: String::new(),
            });
        } else if st == LOGIN_STOP {
            let why = match val(r, "状態の理由") {
                "" => val(r, "内容"),
                w => w,
            };
            esc.push([
                m.into(),
                val(r, "会社名").into(),
                val(r, "担当").into(),
                why.into(),
            ]);
        }
    }
    let office = |r: &Row| match val(r, "事業所名") {
        "" => val(r, "会社名").to_string(),
        o => o.to_string(),
    };
    for r in bruru {
        let st = val(r, "状態");
        let c = status.get_mut("ブルル").expect("ブルル");
        if st == LOGIN_STOP {
            *c.entry(LOGIN_STOP.into()).or_default() += 1;
            esc.push([
                "ブルル".into(),
                office(r),
                String::new(),
                val(r, "指摘の内容").into(),
            ]);
            continue;
        }
        if st != "公開中" || val(r, "指摘の区分").is_empty() {
            continue;
        }
        *c.entry("未修正".into()).or_default() += 1;
        items.push(Item {
            media: "ブルル".into(),
            owner: NO_OWNER.into(),
            company: office(r),
            job_id: val(r, "求人ID").into(),
            title: val(r, "題名").into(),
            category: val(r, "指摘の区分").into(),
            detail: val(r, "指摘の内容").into(),
            status: "未修正（毎朝の取得）".into(),
            page: val(r, "URL").into(),
            key: val(r, "求人ID").into(),
            ..Item::default()
        });
    }
    for r in jobgear {
        let st = val(r, "状態");
        let c = status.get_mut("アイデム").expect("アイデム");
        // 取れなかった・専用PC から届いていない日も、アプリのエスカレーションに出す（2026-12-15）
        if st == LOGIN_STOP || st == "取得できない" {
            *c.entry(st.into()).or_default() += 1;
            esc.push([
                "アイデム".into(),
                String::new(),
                String::new(),
                val(r, "指摘の内容").into(),
            ]);
            continue;
        }
        if st != super::jobgear_patrol::LIVE || val(r, "指摘の区分").is_empty() {
            continue;
        }
        *c.entry("未修正".into()).or_default() += 1;
        items.push(Item {
            media: "アイデム".into(),
            owner: match val(r, "担当") {
                "" => NO_OWNER.to_string(),
                o => o.to_string(),
            },
            company: val(r, "掲載社名").into(),
            job_id: val(r, "仕事ID").into(),
            title: val(r, "キャッチコピー").into(),
            category: val(r, "指摘の区分").into(),
            detail: val(r, "指摘の内容").into(),
            status: "未修正（毎朝の取得）".into(),
            key: val(r, "仕事ID").into(),
            ..Item::default()
        });
    }
    let media_rank = |m: &str| MEDIA.iter().position(|x| *x == m).unwrap_or(9);
    items.sort_by(|a, b| {
        (
            a.owner == NO_OWNER,
            &a.owner,
            &a.company,
            media_rank(&a.media),
            &a.category,
        )
            .cmp(&(
                b.owner == NO_OWNER,
                &b.owner,
                &b.company,
                media_rank(&b.media),
                &b.category,
            ))
    });
    let mut cat = BTreeMap::new();
    let mut owner = BTreeMap::new();
    for x in &items {
        *cat.entry((x.category.clone(), x.media.clone()))
            .or_default() += 1;
        *owner.entry((x.owner.clone(), x.media.clone())).or_default() += 1;
    }
    (
        items,
        esc,
        Summary {
            cat,
            owner,
            status,
            handled: BTreeMap::new(),
            week: week_title,
        },
    )
}

/// 集計の表の位置: (題の行, 見出しの行, 終わりの行, 列の数, 計の行)。
type Table = (usize, usize, usize, usize, Option<usize>);

fn num(v: i64) -> Value {
    json!(v)
}
fn s(v: &str) -> Value {
    json!(v)
}

fn summary_grid(
    sm: &Summary,
    esc: &[[String; 4]],
    made_at: &str,
) -> (Vec<Vec<Value>>, Vec<Table>, (usize, usize)) {
    let mut g: Vec<Vec<Value>> = vec![
        vec![s(&format!("修正箇所の集計　{made_at} 作成"))],
        vec![s(&format!(
            "元: {}（HRハッカー・AirWork、毎週月曜）と {BRURU_TAB}・{JOBGEAR_TAB}（毎朝）。1 件 = 直すところ 1 つ。ブルルは事業所名、アイデムは掲載社名。「直した」「問題ない」は一覧か、アプリの求人チェックの画面で付ける（どちらで付けても同じ記録に残る）。メモは「巡回 …」のタブに書く。",
            sm.week.as_deref().unwrap_or("巡回のタブなし")
        ))],
    ];
    let mut tables = Vec::new();
    let mut table = |g: &mut Vec<Vec<Value>>,
                     title: &str,
                     head: Vec<Value>,
                     body: Vec<Vec<Value>>,
                     total: Option<Vec<Value>>| {
        g.push(vec![]);
        let t = g.len();
        g.push(vec![s(title)]);
        let w = head.len();
        g.push(head);
        g.extend(body);
        let tot = total.map(|row| {
            g.push(row);
            g.len() - 1
        });
        tables.push((t, t + 1, g.len(), w, tot));
        t + 1
    };
    let media_head = |first: &str| {
        let mut h = vec![s(first)];
        h.extend(MEDIA.iter().map(|m| s(m)));
        h.push(s("計"));
        h
    };

    // 区分ごと（多い順）
    let mut cats: BTreeMap<&str, i64> = BTreeMap::new();
    for ((c, _), n) in &sm.cat {
        *cats.entry(c).or_default() += n;
    }
    let mut cat_order: Vec<(&str, i64)> = cats.into_iter().collect();
    cat_order.sort_by(|a, b| b.1.cmp(&a.1));
    let get = |map: &BTreeMap<(String, String), i64>, k: &str, m: &str| {
        map.get(&(k.to_string(), m.to_string()))
            .copied()
            .unwrap_or(0)
    };
    let body: Vec<Vec<Value>> = cat_order
        .iter()
        .map(|(c, _)| {
            let row: Vec<i64> = MEDIA.iter().map(|m| get(&sm.cat, c, m)).collect();
            let mut v = vec![s(c)];
            v.extend(row.iter().map(|n| num(*n)));
            v.push(num(row.iter().sum()));
            v
        })
        .collect();
    let tot: Vec<i64> = MEDIA
        .iter()
        .map(|m| cat_order.iter().map(|(c, _)| get(&sm.cat, c, m)).sum())
        .collect();
    let mut total = vec![s("計")];
    total.extend(tot.iter().map(|n| num(*n)));
    total.push(num(tot.iter().sum()));
    let n_body = body.len();
    let head = table(
        &mut g,
        "区分ごとの直すところ",
        media_head("区分"),
        body,
        Some(total),
    );
    let chart = (head, 1 + n_body);

    // 媒体ごとの状態
    let body = MEDIA
        .iter()
        .map(|m| {
            let c = &sm.status[*m];
            let n = |k: &str| c.get(k).copied().unwrap_or(0);
            let h = sm.handled.get(*m).copied().unwrap_or([0; 3]);
            vec![
                s(m),
                num(OPEN.iter().map(|k| n(k)).sum()),
                num(h[0]),
                num(h[1]),
                num(h[2]),
                num(n("新しく出た指摘")),
                num(n(LOGIN_STOP)),
                num(n("直った") + n("中身は同じで指摘が消えた")),
                num(n("掲載終了")),
            ]
        })
        .collect();
    table(
        &mut g,
        "媒体ごとの状態（HRハッカー・AirWork は巡回の週、ブルル・アイデムは毎朝の取得）",
        [
            "媒体",
            "直すもの",
            "うち手つかず",
            "うち直した",
            "うち問題ない",
            "うち新しく出た",
            "ログインで止まっている",
            "直った",
            "掲載終了",
        ]
        .iter()
        .map(|h| s(h))
        .collect(),
        body,
        None,
    );

    // 担当ごと（多い順、担当なしは最後）
    let mut owners: BTreeMap<&str, i64> = BTreeMap::new();
    for ((o, _), n) in &sm.owner {
        *owners.entry(o).or_default() += n;
    }
    let mut owner_order: Vec<(&str, i64)> = owners.into_iter().collect();
    owner_order.sort_by(|a, b| (a.0 == NO_OWNER, -a.1, a.0).cmp(&(b.0 == NO_OWNER, -b.1, b.0)));
    let body = owner_order
        .iter()
        .map(|(o, _)| {
            let row: Vec<i64> = MEDIA.iter().map(|m| get(&sm.owner, o, m)).collect();
            let mut v = vec![s(o)];
            v.extend(row.iter().map(|n| num(*n)));
            v.push(num(row.iter().sum()));
            v
        })
        .collect();
    table(
        &mut g,
        "担当ごとの直すところ（ブルルは担当の情報が無い）",
        media_head("担当"),
        body,
        None,
    );
    table(
        &mut g,
        &format!(
            "エスカレーション：ログインできない {} 件（ID・パスワードはシート側で直す）",
            esc.len()
        ),
        ["会社名・事業所名", "媒体", "担当", "内容"]
            .iter()
            .map(|h| s(h))
            .collect(),
        esc.iter()
            .map(|e| vec![s(&e[1]), s(&e[0]), s(&e[2]), s(&e[3])])
            .collect(),
        None,
    );
    table(
        &mut g,
        "この一覧に入っていない媒体",
        vec![s("媒体"), s("理由")],
        NOT_COVERED.iter().map(|(m, r)| vec![s(m), s(r)]).collect(),
        None,
    );
    let width = g.iter().map(Vec::len).max().unwrap_or(1);
    for r in &mut g {
        r.resize(width, s(""));
    }
    (g, tables, chart)
}

// ---- 書式（sheet_style.py と同じ） ----

fn rng(sid: i64, r0: usize, r1: usize, c0: usize, c1: usize) -> Value {
    json!({"sheetId": sid, "startRowIndex": r0, "endRowIndex": r1, "startColumnIndex": c0, "endColumnIndex": c1})
}

fn cell_fmt(range: Value, fmt: Value, fields: &str) -> Value {
    json!({"repeatCell": {"range": range, "cell": {"userEnteredFormat": fmt}, "fields": fields}})
}

/// 前に付けた帯・条件付きの色を消す要求。
fn clear_old(sid: i64, meta: &Value) -> Vec<Value> {
    let mut reqs: Vec<Value> = meta["bandedRanges"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| json!({"deleteBanding": {"bandedRangeId": b["bandedRangeId"]}}))
        .collect();
    let n = meta["conditionalFormats"].as_array().map_or(0, Vec::len);
    reqs.extend(
        (0..n).map(|_| json!({"deleteConditionalFormatRule": {"sheetId": sid, "index": 0}})),
    );
    reqs
}

fn width_req(sid: i64, start: usize, end: usize, px: i64) -> Value {
    json!({"updateDimensionProperties": {
        "range": {"sheetId": sid, "dimension": "COLUMNS", "startIndex": start, "endIndex": end},
        "properties": {"pixelSize": px}, "fields": "pixelSize"}})
}

/// 1 行目が見出しの表を整える。rules は (式, 書式)。式の {列名} は列の文字に置き換える（2 行目の式）。
fn style_table(
    sid: i64,
    meta: &Value,
    header: &[String],
    n_rows: usize,
    widths: &[(&str, i64)],
    wrap: &[&str],
    freeze_cols: usize,
    rules: &[(String, Value)],
    strong_col: Option<&str>,
) -> Vec<Value> {
    let n_cols = header.len().max(1);
    let n_rows = n_rows.max(2);
    let letter: HashMap<&str, String> = header
        .iter()
        .enumerate()
        .map(|(i, h)| (h.as_str(), col_letter(i)))
        .collect();
    let mut reqs = clear_old(sid, meta);
    reqs.extend([
        json!({"repeatCell": {"range": rng(sid, 0, n_rows + 200, 0, n_cols), "cell": {}, "fields": "userEnteredFormat"}}),
        json!({"updateSheetProperties": {"properties": {"sheetId": sid, "gridProperties": {
            "frozenRowCount": 1, "frozenColumnCount": freeze_cols}},
            "fields": "gridProperties.frozenRowCount,gridProperties.frozenColumnCount"}}),
        cell_fmt(rng(sid, 0, n_rows, 0, n_cols),
                 json!({"textFormat": {"fontSize": 10}, "verticalAlignment": "TOP", "wrapStrategy": "CLIP"}),
                 "userEnteredFormat(textFormat.fontSize,verticalAlignment,wrapStrategy)"),
        cell_fmt(rng(sid, 0, 1, 0, n_cols),
                 json!({"backgroundColor": head_bg(), "textFormat": {"bold": true, "fontSize": 10},
                        "verticalAlignment": "MIDDLE", "wrapStrategy": "WRAP"}),
                 "userEnteredFormat(backgroundColor,textFormat,verticalAlignment,wrapStrategy)"),
        json!({"updateDimensionProperties": {"range": {"sheetId": sid, "dimension": "ROWS", "startIndex": 0, "endIndex": 1},
                                             "properties": {"pixelSize": 34}, "fields": "pixelSize"}}),
        json!({"updateBorders": {"range": rng(sid, 0, 1, 0, n_cols),
                                 "bottom": {"style": "SOLID_MEDIUM", "color": rgb(0.13, 0.13, 0.13)}}}),
        json!({"setBasicFilter": {"filter": {"range": rng(sid, 0, n_rows, 0, n_cols)}}}),
    ]);
    for (i, h) in header.iter().enumerate() {
        if let Some((_, px)) = widths.iter().find(|(k, _)| *k == h.as_str()) {
            reqs.push(width_req(sid, i, i + 1, *px));
        }
        if wrap.contains(&h.as_str()) {
            reqs.push(cell_fmt(
                rng(sid, 1, n_rows, i, i + 1),
                json!({"wrapStrategy": "WRAP"}),
                "userEnteredFormat.wrapStrategy",
            ));
        }
    }
    // 後に足した規則ほど先に効く（index 0 に入れる）ので、弱いものから足す
    for (formula, fmt) in rules.iter().rev() {
        let mut f = formula.clone();
        for (h, l) in &letter {
            f = f.replace(&format!("{{{h}}}"), l);
        }
        reqs.push(json!({"addConditionalFormatRule": {"index": 0, "rule": {
            "ranges": [rng(sid, 1, n_rows, 0, n_cols)],
            "booleanRule": {"condition": {"type": "CUSTOM_FORMULA", "values": [{"userEnteredValue": format!("={f}")}]},
                            "format": fmt}}}}));
    }
    if let Some(i) = strong_col.and_then(|c| header.iter().position(|h| h == c)) {
        reqs.push(json!({"addConditionalFormatRule": {"index": 0, "rule": {
            "ranges": [rng(sid, 1, n_rows, i, i + 1)],
            "booleanRule": {"condition": {"type": "TEXT_EQ", "values": [{"userEnteredValue": "強い"}]},
                            "format": {"textFormat": {"bold": true, "foregroundColor": rgb(0.54, 0.165, 0.12)}}}}}}));
    }
    reqs
}

/// 状態の列の値で行に色を付ける規則（巡回のタブ・一覧で共通）。
fn status_rules(col: &str) -> Vec<(String, Value)> {
    let c = format!("${{{col}}}2");
    vec![
        (
            format!("OR(LEFT({c},5)=\"新しく出た\",{c}=\"初回の一覧\")"),
            json!({"backgroundColor": row_new()}),
        ),
        (
            format!("{c}=\"ログインで止まっている\""),
            json!({"backgroundColor": row_stop()}),
        ),
        (
            format!("OR({c}=\"直った\",{c}=\"中身は同じで指摘が消えた\")"),
            json!({"backgroundColor": row_done()}),
        ),
        (
            format!("{c}=\"掲載終了\""),
            json!({"textFormat": {"foregroundColor": gray()}}),
        ),
    ]
}

/// 一覧の行の色: 問題ない → 薄い字、直した → 緑、あとは状態の色。
fn list_rules() -> Vec<(String, Value)> {
    let mut r = vec![
        (
            "${問題ない}2=TRUE".to_string(),
            json!({"textFormat": {"foregroundColor": gray()}}),
        ),
        (
            "${直した}2=TRUE".to_string(),
            json!({"backgroundColor": row_done()}),
        ),
    ];
    r.extend(status_rules("状態"));
    r
}

/// URL の列を「開く」のリンクにする（2 行目から）。
fn link_cells(sid: i64, col: usize, urls: &[String]) -> Value {
    let rows: Vec<Value> = urls
        .iter()
        .map(|u| {
            if u.starts_with("http") {
                json!({"values": [{"userEnteredValue": {"stringValue": "開く"},
                                   "textFormatRuns": [{"startIndex": 0, "format": {"link": {"uri": u}}}]}]})
            } else {
                json!({"values": [{"userEnteredValue": {"stringValue": ""}}]})
            }
        })
        .collect();
    json!({"updateCells": {"range": rng(sid, 1, 1 + urls.len(), col, col + 1), "rows": rows,
                           "fields": "userEnteredValue,textFormatRuns"}})
}

/// 同じ値（担当）が続くまとまりを、1 つおきに薄い色にする（2 行目から）。
fn group_bands(sid: i64, keys: &[String], n_cols: usize) -> Vec<Value> {
    let mut reqs = Vec::new();
    let (mut start, mut on) = (0usize, false);
    for i in 1..=keys.len() {
        if i == keys.len() || keys[i] != keys[start] {
            if on {
                reqs.push(cell_fmt(
                    rng(sid, 1 + start, 1 + i, 0, n_cols),
                    json!({"backgroundColor": rgb(0.969, 0.961, 0.941)}),
                    "userEnteredFormat.backgroundColor",
                ));
            }
            on = !on;
            start = i;
        }
    }
    reqs
}

fn zero_dash(range: Value) -> Value {
    cell_fmt(
        range,
        json!({"numberFormat": {"type": "NUMBER", "pattern": "0;-0;\"–\""}}),
        "userEnteredFormat.numberFormat",
    )
}

// ---- シートの読み書き ----

pub(super) async fn sheets_meta(sa: &GoogleSa, sheet: &str) -> Result<Vec<Value>, String> {
    let url = format!("{SHEETS_API}/{sheet}");
    let v = sa
        .get(&url, &[("fields", "sheets(properties(sheetId,title,index),charts(chartId),bandedRanges(bandedRangeId),conditionalFormats(booleanRule))")])
        .await
        .map_err(sheet_err)?;
    Ok(v["sheets"].as_array().cloned().unwrap_or_default())
}

fn title_of(m: &Value) -> &str {
    m["properties"]["title"].as_str().unwrap_or("")
}

fn sid_of(m: &Value) -> i64 {
    m["properties"]["sheetId"].as_i64().unwrap_or(0)
}

pub(super) async fn read_values(
    sa: &GoogleSa,
    sheet: &str,
    title: &str,
) -> Result<Vec<Vec<String>>, String> {
    read_range(sa, sheet, title, "A1:Z").await
}

/// タブの決まった範囲を読む（行末の空のセルは返らない）。
pub(super) async fn read_range(
    sa: &GoogleSa,
    sheet: &str,
    title: &str,
    cells: &str,
) -> Result<Vec<Vec<String>>, String> {
    let url = format!("{SHEETS_API}/{sheet}/values:batchGet");
    let range = a1(title, cells);
    let v = sa
        .get(
            &url,
            &[
                ("ranges", range.as_str()),
                ("valueRenderOption", "FORMATTED_VALUE"),
            ],
        )
        .await
        .map_err(sheet_err)?;
    Ok(v["valueRanges"][0]["values"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|r| {
                    r.as_array()
                        .map(|c| {
                            c.iter()
                                .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string))
                                .collect()
                        })
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default())
}

pub(super) async fn batch(
    sa: &GoogleSa,
    sheet: &str,
    requests: Vec<Value>,
) -> Result<Value, String> {
    if requests.is_empty() {
        return Ok(Value::Null);
    }
    sa.post(
        &format!("{SHEETS_API}/{sheet}:batchUpdate"),
        &[],
        &json!({"requests": requests}),
    )
    .await
    .map_err(sheet_err)
}

/// タブの中身を消して書き直す（無ければ index の位置に作る）。戻り値はタブの sheetId。
pub(super) async fn rewrite_tab(
    sa: &GoogleSa,
    sheet: &str,
    metas: &[Value],
    title: &str,
    index: Option<usize>,
    rows: usize,
    cols: usize,
    values: Vec<Vec<Value>>,
) -> Result<i64, String> {
    let grid = json!({"rowCount": rows.max(50), "columnCount": cols});
    let sid = match metas.iter().find(|m| title_of(m) == title) {
        Some(m) => {
            let sid = sid_of(m);
            sa.post(
                &format!("{SHEETS_API}/{sheet}/values:batchClear"),
                &[],
                &json!({"ranges": [a1(title, "A1:ZZ")]}),
            )
            .await
            .map_err(sheet_err)?;
            batch(
                sa,
                sheet,
                vec![json!({"updateSheetProperties": {
                "properties": {"sheetId": sid, "gridProperties": grid},
                "fields": "gridProperties.rowCount,gridProperties.columnCount"}})],
            )
            .await?;
            sid
        }
        None => {
            let mut props = json!({"title": title, "gridProperties": grid});
            if let Some(i) = index {
                props["index"] = json!(i);
            }
            let r = batch(sa, sheet, vec![json!({"addSheet": {"properties": props}})]).await?;
            r["replies"][0]["addSheet"]["properties"]["sheetId"]
                .as_i64()
                .ok_or("タブを作れなかった")?
        }
    };
    sa.post(
        &format!("{SHEETS_API}/{sheet}/values:batchUpdate"),
        &[],
        &json!({"valueInputOption": "RAW", "data": [{"range": a1(title, "A1"), "values": values}]}),
    )
    .await
    .map_err(sheet_err)?;
    Ok(sid)
}

fn jst_now() -> String {
    Utc::now()
        .with_timezone(&chrono::FixedOffset::east_opt(9 * 3600).expect("日本時間"))
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// 「ブルル 取得」のタブの書式（取得のたびに付け直す）。
pub(super) fn bruru_style(sid: i64, meta: &Value, header: &[String], n_rows: usize) -> Vec<Value> {
    style_table(
        sid,
        meta,
        header,
        n_rows,
        &BRURU_WIDTHS,
        &["指摘の内容"],
        2,
        &[
            (
                "AND(${状態}2=\"公開中\",LEN(${指摘の区分}2)>0)".into(),
                json!({"backgroundColor": row_new()}),
            ),
            (
                "${状態}2=\"ログインで止まっている\"".into(),
                json!({"backgroundColor": row_stop()}),
            ),
            (
                "${状態}2=\"受付中止\"".into(),
                json!({"textFormat": {"foregroundColor": gray()}}),
            ),
        ],
        None,
    )
}

/// 「アイデム 取得」のタブの書式（取得のたびに付け直す）。
fn jobgear_style(sid: i64, meta: &Value, header: &[String], n_rows: usize) -> Vec<Value> {
    style_table(
        sid,
        meta,
        header,
        n_rows,
        &JOBGEAR_WIDTHS,
        &["指摘の内容"],
        2,
        &[
            (
                "AND(${状態}2=\"掲載中\",LEN(${指摘の区分}2)>0)".into(),
                json!({"backgroundColor": row_new()}),
            ),
            (
                "${状態}2=\"ログインで止まっている\"".into(),
                json!({"backgroundColor": row_stop()}),
            ),
            (
                "${状態}2<>\"掲載中\"".into(),
                json!({"textFormat": {"foregroundColor": gray()}}),
            ),
        ],
        None,
    )
}

/// 取得したタブ（週の巡回・ブルル・アイデム）のほうが、集計の作成時刻より新しいか。
/// 取得は書けたのに一覧の作り直しだけ失敗すると、取得は済みの扱いなので、これを見てやり直す。
pub(super) async fn behind(sa: &GoogleSa, sheet: &str) -> Result<bool, String> {
    let metas = sheets_meta(sa, sheet).await?;
    let mut newest = metas
        .iter()
        .filter_map(|m| title_of(m).strip_prefix(WEEK_PREFIX))
        .filter(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
        .max()
        .unwrap_or_default()
        .to_string();
    let mut made = String::new();
    for (tab, cell) in [
        (BRURU_TAB, "A2:A2"),
        (JOBGEAR_TAB, "A2:A2"),
        (SUM_TAB, "A1:A1"),
    ] {
        if !metas.iter().any(|m| title_of(m) == tab) {
            continue;
        }
        let v = read_range(sa, sheet, tab, cell).await?;
        let v = v.first().and_then(|r| r.first()).map_or("", String::as_str);
        if tab == SUM_TAB {
            made = v.trim_start_matches("修正箇所の集計").trim().to_string();
        } else if v.starts_with("20") {
            newest = newest.max(v.to_string());
        }
    }
    Ok(newest > made)
}

/// 一覧と集計を作り直す。戻り値はログ用の件数だけ（会社名・中身は入れない）。
pub(super) async fn rebuild(sa: &GoogleSa, sheet: &str) -> Result<String, String> {
    let metas = sheets_meta(sa, sheet).await?;
    let week_title = metas
        .iter()
        .map(title_of)
        .filter(|t| {
            t.strip_prefix(WEEK_PREFIX)
                .is_some_and(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
        })
        .max()
        .map(str::to_string);
    let week_values = match &week_title {
        Some(t) => read_values(sa, sheet, t).await?,
        None => Vec::new(),
    };
    let has_bruru = metas.iter().any(|m| title_of(m) == BRURU_TAB);
    let bruru_values = if has_bruru {
        read_values(sa, sheet, BRURU_TAB).await?
    } else {
        Vec::new()
    };
    let has_jobgear = metas.iter().any(|m| title_of(m) == JOBGEAR_TAB);
    let jobgear_values = if has_jobgear {
        read_values(sa, sheet, JOBGEAR_TAB).await?
    } else {
        Vec::new()
    };
    let (mut items, esc, mut sm) = build(
        week_title.clone(),
        &rows_of(&week_values),
        &rows_of(&bruru_values),
        &rows_of(&jobgear_values),
    );
    // 「直した」「問題ない」: シートの一覧で付けた分を記録に写してから、記録の値を一覧に載せる
    let _guard = checks::lock().lock().await;
    let mut rec = checks::read(sa, sheet).await?;
    let pulled = checks::pull_sheet_edits(sa, sheet, &mut rec).await?;
    // 巡回のタブに書いてあった「済」などを、最初の 1 回だけ「直した」として写す
    let mut seen = std::collections::HashSet::new();
    let mut seeds = Vec::new();
    for x in &items {
        let k = (x.media.clone(), x.key.clone(), x.category.clone());
        if !x.key.is_empty()
            && !x.check.trim().is_empty()
            && !rec.marks.contains_key(&k)
            && seen.insert(k.clone())
        {
            seeds.push(checks::Edit {
                key: k,
                state: checks::DONE.to_string(),
                by: "巡回のタブのチェック".to_string(),
                company: x.company.clone(),
                detail: x.detail.clone(),
            });
        }
    }
    let seeded = seeds.len();
    checks::set(sa, sheet, &mut rec, seeds).await?;
    for x in &mut items {
        let k = (x.media.clone(), x.key.clone(), x.category.clone());
        if x.key.is_empty() {
            continue;
        }
        x.state = rec
            .marks
            .get(&k)
            .map(|m| m.state.clone())
            .unwrap_or_default();
        let h = sm.handled.entry(x.media.clone()).or_insert([0; 3]);
        match x.state.as_str() {
            checks::DONE => h[1] += 1,
            checks::FINE => h[2] += 1,
            _ => h[0] += 1,
        }
    }
    let (grid, tables, (chart_head, chart_n)) = summary_grid(&sm, &esc, &jst_now());

    let mut list: Vec<Vec<Value>> = vec![LIST_HEADER.iter().map(|h| s(h)).collect()];
    list.extend(items.iter().map(|x| {
        LIST_HEADER
            .iter()
            .map(|h| match *h {
                "直した" => json!(x.state == checks::DONE),
                "問題ない" => json!(x.state == checks::FINE),
                _ => s(&x.cell(h)),
            })
            .collect()
    }));
    let lw = rewrite_tab(
        sa,
        sheet,
        &metas,
        LIST_TAB,
        Some(1),
        items.len() + 5,
        LIST_HEADER.len(),
        list,
    )
    .await?;
    // 作成時刻は集計にあるので、一覧を書けてから書く（一覧だけ失敗したときに、作り直せたことにしない）
    let sw = rewrite_tab(
        sa,
        sheet,
        &metas,
        SUM_TAB,
        Some(0),
        grid.len() + 5,
        16,
        grid.clone(),
    )
    .await?;

    let metas = sheets_meta(sa, sheet).await?;
    let meta = |t: &str| {
        metas
            .iter()
            .find(|m| title_of(m) == t)
            .cloned()
            .unwrap_or(Value::Null)
    };
    let header: Vec<String> = LIST_HEADER.iter().map(|h| h.to_string()).collect();
    let mut reqs = style_table(
        lw,
        &meta(LIST_TAB),
        &header,
        items.len() + 1,
        &LIST_WIDTHS,
        &["直すところ（内容）", "メモ"],
        2,
        &list_rules(),
        Some("強さ"),
    );
    // 「直した」「問題ない」はチェックボックス、求人の鍵は薄く（前の回の入力規則は先に外す）
    reqs.push(json!({"setDataValidation": {"range": rng(lw, 0, items.len() + 200, 0, LIST_HEADER.len())}}));
    for h in [checks::DONE, checks::FINE] {
        let col = LIST_HEADER.iter().position(|x| *x == h).expect("列");
        reqs.push(
            json!({"setDataValidation": {"range": rng(lw, 1, items.len() + 1, col, col + 1),
                         "rule": {"condition": {"type": "BOOLEAN"}, "strict": true}}}),
        );
        reqs.push(cell_fmt(
            rng(lw, 1, items.len() + 1, col, col + 1),
            json!({"horizontalAlignment": "CENTER"}),
            "userEnteredFormat.horizontalAlignment",
        ));
    }
    let kc = LIST_HEADER
        .iter()
        .position(|x| *x == "求人の鍵")
        .expect("列");
    reqs.push(cell_fmt(
        rng(lw, 1, items.len() + 1, kc, kc + 2),
        json!({"textFormat": {"foregroundColor": gray(), "fontSize": 8}}),
        "userEnteredFormat.textFormat",
    ));
    reqs.extend(group_bands(
        lw,
        &items.iter().map(|x| x.owner.clone()).collect::<Vec<_>>(),
        LIST_HEADER.len(),
    ));
    for h in ["求人ページ", "HubSpot"] {
        let col = LIST_HEADER.iter().position(|x| *x == h).expect("列");
        reqs.push(link_cells(
            lw,
            col,
            &items.iter().map(|x| x.cell(h)).collect::<Vec<_>>(),
        ));
    }

    // 集計: 題・見出しの色、表の枠、数字は中央、計の行は太字、横棒グラフ（前のグラフは消す）
    let sm_meta = meta(SUM_TAB);
    reqs.extend(
        sm_meta["charts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| json!({"deleteEmbeddedObject": {"objectId": c["chartId"]}})),
    );
    reqs.extend(clear_old(sw, &sm_meta));
    let (n_rows, n_cols) = (grid.len(), grid[0].len());
    reqs.push(json!({"repeatCell": {"range": rng(sw, 0, n_rows + 200, 0, 16), "cell": {}, "fields": "userEnteredFormat"}}));
    reqs.extend([
        json!({"updateSheetProperties": {"properties": {"sheetId": sw, "gridProperties": {"hideGridlines": true}},
                                         "fields": "gridProperties.hideGridlines"}}),
        cell_fmt(rng(sw, 0, n_rows, 0, n_cols),
                 json!({"textFormat": {"fontSize": 10}, "verticalAlignment": "MIDDLE", "wrapStrategy": "OVERFLOW_CELL"}),
                 "userEnteredFormat(textFormat,verticalAlignment,wrapStrategy)"),
        cell_fmt(rng(sw, 0, 1, 0, 1), json!({"textFormat": {"fontSize": 15, "bold": true}}), "userEnteredFormat.textFormat"),
        cell_fmt(rng(sw, 1, 2, 0, 1), json!({"textFormat": {"fontSize": 9, "foregroundColor": gray()}}), "userEnteredFormat.textFormat"),
        width_req(sw, 0, 1, 230),
        width_req(sw, 1, n_cols, 96),
    ]);
    for (t, h, end, nc, tot_row) in &tables {
        let (t, h, end, nc) = (*t, *h, *end, *nc);
        reqs.push(cell_fmt(
            rng(sw, t, t + 1, 0, 1),
            json!({"textFormat": {"bold": true, "fontSize": 11}}),
            "userEnteredFormat.textFormat",
        ));
        reqs.push(cell_fmt(rng(sw, h, h + 1, 0, nc),
                           json!({"backgroundColor": head_bg(), "textFormat": {"bold": true}, "wrapStrategy": "WRAP",
                                  "horizontalAlignment": "CENTER"}),
                           "userEnteredFormat(backgroundColor,textFormat.bold,wrapStrategy,horizontalAlignment)"));
        let side = json!({"style": "SOLID", "color": border()});
        reqs.push(json!({"updateBorders": {"range": rng(sw, h, end, 0, nc), "top": side, "bottom": side, "left": side,
                                           "right": side, "innerHorizontal": side, "innerVertical": side}}));
        let second = grid[h].get(1).and_then(Value::as_str).unwrap_or("");
        if MEDIA.contains(&second) || second == "直すもの" {
            reqs.push(cell_fmt(
                rng(sw, h + 1, end, 1, nc),
                json!({"horizontalAlignment": "CENTER"}),
                "userEnteredFormat.horizontalAlignment",
            ));
            reqs.push(zero_dash(rng(sw, h + 1, end, 1, nc)));
        }
        if let Some(r) = tot_row {
            reqs.push(cell_fmt(
                rng(sw, *r, r + 1, 0, nc),
                json!({"textFormat": {"bold": true}, "backgroundColor": head_bg()}),
                "userEnteredFormat(textFormat.bold,backgroundColor)",
            ));
        }
    }
    if chart_n > 1 {
        let src = |c: usize| json!({"sourceRange": {"sources": [rng(sw, chart_head, chart_head + chart_n, c, c + 1)]}});
        let series: Vec<Value> = MEDIA
            .iter()
            .enumerate()
            .map(|(i, m)| json!({"series": src(i + 1), "targetAxis": "BOTTOM_AXIS", "colorStyle": {"rgbColor": media_color(m)}}))
            .collect();
        reqs.push(json!({"addChart": {"chart": {
            "spec": {"title": "区分ごとの直すところ（媒体別）", "fontName": "Noto Sans JP",
                     "basicChart": {"chartType": "BAR", "stackedType": "STACKED", "legendPosition": "TOP_LEGEND",
                                    "headerCount": 1,
                                    "axis": [{"position": "BOTTOM_AXIS", "title": "件数"}, {"position": "LEFT_AXIS", "title": ""}],
                                    "domains": [{"domain": src(0)}],
                                    "series": series}},
            "position": {"overlayPosition": {"anchorCell": {"sheetId": sw, "rowIndex": 2, "columnIndex": n_cols + 1},
                                             "widthPixels": 640, "heightPixels": 26 * chart_n + 110}}}}}));
    }

    // 元のタブも同じ決まりで整える（値は変えない）
    if let (Some(t), Some(head)) = (&week_title, week_values.first()) {
        let m = meta(t);
        reqs.extend(style_table(
            sid_of(&m),
            &m,
            head,
            week_values.len(),
            &WEEK_WIDTHS,
            &["内容", "状態の理由", "変わった中身（前 → 後）", "メモ"],
            1,
            &status_rules("状態"),
            Some("強さ"),
        ));
    }
    // チェックの記録（値は変えない）
    let rm = meta(checks::RECORD_TAB);
    if !rm.is_null() {
        let head: Vec<String> = checks::RECORD_HEADER
            .iter()
            .map(|h| h.to_string())
            .collect();
        reqs.extend(style_table(
            sid_of(&rm),
            &rm,
            &head,
            rec.marks.len() + 1,
            &[
                ("媒体", 80),
                ("求人の鍵", 110),
                ("区分", 150),
                ("対応", 70),
                ("更新日時", 120),
                ("更新した人", 200),
                ("会社名・事業所名", 190),
                ("直すところ（内容）", 400),
            ],
            &["直すところ（内容）"],
            0,
            &[
                (
                    "${対応}2=\"問題ない\"".to_string(),
                    json!({"textFormat": {"foregroundColor": gray()}}),
                ),
                (
                    "${対応}2=\"直した\"".to_string(),
                    json!({"backgroundColor": row_done()}),
                ),
            ],
            None,
        ));
    }
    if let Some(head) = bruru_values.first() {
        let m = meta(BRURU_TAB);
        reqs.extend(bruru_style(sid_of(&m), &m, head, bruru_values.len()));
    }
    if let Some(head) = jobgear_values.first() {
        let m = meta(JOBGEAR_TAB);
        reqs.extend(jobgear_style(sid_of(&m), &m, head, jobgear_values.len()));
    }
    batch(sa, sheet, reqs).await?;

    let mut by_media: BTreeMap<&str, usize> = BTreeMap::new();
    for x in &items {
        *by_media.entry(x.media.as_str()).or_default() += 1;
    }
    Ok(format!(
        "一覧 {} 件 {:?} / エスカレーション {} 件 / 元の週のタブ {} / シートで付けたチェックを記録へ {pulled} 件・巡回のタブから {seeded} 件",
        items.len(),
        by_media,
        esc.len(),
        week_title.as_deref().unwrap_or("なし")
    ))
}
