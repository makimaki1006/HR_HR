//! ユニットのフォルダに、配下のメンバーを列に並べた横長の表（`members_wide.csv`）を足す（RL31）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL31-unit-members-wide.md`
//! 決定: `docs/architecture/rikurozi-ops-jan-mock-plan.md` §5 の項目 28（2026-12-19 オーナー:
//!       ユニット長が配下を横に並べて見る表は、書き出しで横長の表も出す。シートの数式では作らない）
//!
//! - 元は、そのユニットのフォルダの `progress.csv`（RL21 の決まりで入った、`as_of` の所属で
//!   配下のメンバーの行と、そのユニットの行）。見出しの列の名前で読む。
//! - 作るのは `units/<unit_id>/` だけ（`all/`・`members/` には置かない）。そのフォルダに
//!   `progress.csv` があるときだけ作る（入力に無いとき・設定 `views.manage_only_files` で
//!   管理向けだけになっているときは作らない）。
//! - 値は元の `progress.csv` の `actual` の文字列のまま（読み直して書き直さない）。
//! - `unit_total` はユニットの行の数（RL14 の数え方では日ごとの所属で数える）。メンバーの列は
//!   `as_of` の所属で選ぶので、月の途中でユニットを移ったメンバーがいると、メンバーの列の合計と
//!   `unit_total` は合わない（そのまま出す。シートの `説明` のタブに書く）。
//! - 名前の列は出さない（名前は `index.csv` にあり、`index.csv` は共有しない決まり）。

use anyhow::{anyhow, bail, Result};
use std::collections::BTreeMap;

use super::calls_check_export::hubspot_per_zoom_pct;
use super::summary_export::csv_line;
use super::views_export::{Content, Plan};

/// 作るファイルの名前。
const FILE_NAME: &str = "members_wide.csv";

/// 元にするファイルの名前。
const PROGRESS_FILE: &str = "progress.csv";

/// 元の CSV で読む列の名前。
const COLUMN_SCOPE_TYPE: &str = "scope_type";
const COLUMN_SCOPE_ID: &str = "scope_id";
const COLUMN_METRIC: &str = "metric";
const COLUMN_ACTUAL: &str = "actual";

/// 範囲の種類（元の CSV の値）。
const SCOPE_MEMBER: &str = "member";
const SCOPE_UNIT: &str = "unit";

/// 横長の表の見出しの固定の列。
const HEADER_METRIC: &str = "metric";
const HEADER_LABEL: &str = "label";
const HEADER_UNIT_TOTAL: &str = "unit_total";

/// 値を出す行（`metric`, `label`）。12 月の見本のユニット長向けの並びと同じ。
///
/// `label` は固定の文（元の `metric_label` は使わない。行の有る日と無い日で形を変えないため。
/// RL32 のまとめと同じ決め方）。
const VALUE_ROWS: [(&str, &str); 6] = [
    ("calls", "発信"),
    ("connected_calls", "架電"),
    ("contacts", "接触"),
    ("appointments", "アポ"),
    ("meetings_held", "商談"),
    ("won", "成約"),
];

/// 割合の行（`metric`, `label`）。`appointments ÷ connected_calls × 100` の小数 1 桁。
const PCT_ROW: (&str, &str) = ("appointments_per_connected_calls_pct", "アポ ÷ 架電（%）");

/// 割合の分母（架電）と分子（アポ）の `metric`。
const METRIC_CONNECTED_CALLS: &str = "connected_calls";
const METRIC_APPOINTMENTS: &str = "appointments";

/// ユニットのフォルダの `progress.csv` を読んだもの。
struct UnitProgress {
    /// 範囲（`scope_type`・`scope_id`）→ `metric` → `actual`（元の文字列）。
    scopes: BTreeMap<(String, String), BTreeMap<String, String>>,
}

impl UnitProgress {
    /// その範囲のその指標の `actual`（元の文字列）。行が無ければ `None`。
    fn actual(&self, scope_type: &str, scope_id: &str, metric: &str) -> Option<&str> {
        self.scopes
            .get(&(scope_type.to_string(), scope_id.to_string()))
            .and_then(|values| values.get(metric))
            .map(String::as_str)
    }
}

/// `plan` のユニットのフォルダに `members_wide.csv` を足す。
///
/// - 入力に同じ名前のファイルがあればエラー（何も書かない。呼び出すのは書く前）。
/// - 途中でエラーになっても `plan` を変えない（全部作ってから足す）。
pub(super) fn add_members_wide(plan: &mut Plan) -> Result<()> {
    if plan.all.contains_key(FILE_NAME) {
        bail!(
            "入力に {FILE_NAME} があります。export-views が作るファイルと同じ名前なので、入力から外してください"
        );
    }

    // 先に全部作る（どれか 1 つでエラーになったら、計画を中途半端に変えない）。
    let mut contents: Vec<(String, Content)> = Vec::new();
    for (unit_id, files) in &plan.units {
        // そのユニットのフォルダに `progress.csv` があるときだけ作る。
        let Some(progress) = files.get(PROGRESS_FILE) else {
            continue;
        };
        contents.push((unit_id.clone(), members_wide_content(unit_id, progress)?));
    }

    for (unit_id, content) in contents {
        if let Some(files) = plan.units.get_mut(&unit_id) {
            files.insert(FILE_NAME.to_string(), content);
        }
    }
    Ok(())
}

/// 1 つのユニットのフォルダの `members_wide.csv` の中身（純粋な計算）。
fn members_wide_content(unit_id: &str, progress: &Content) -> Result<Content> {
    let parsed = parse_progress(progress)?;
    let member_ids = member_columns(&parsed);

    // 値の列の並び: `unit_total`（そのユニットの行）→ メンバーの列。
    let mut columns: Vec<(&str, &str)> = Vec::with_capacity(1 + member_ids.len());
    columns.push((SCOPE_UNIT, unit_id));
    for member_id in &member_ids {
        columns.push((SCOPE_MEMBER, member_id.as_str()));
    }

    let mut header_fields: Vec<&str> = vec![HEADER_METRIC, HEADER_LABEL, HEADER_UNIT_TOTAL];
    header_fields.extend(member_ids.iter().map(String::as_str));
    let header = csv_line(&header_fields);

    // 行（元の行が無くても、行は必ず出す）。
    let mut rows: Vec<String> = Vec::with_capacity(VALUE_ROWS.len() + 1);
    for (metric, label) in VALUE_ROWS {
        let mut fields: Vec<&str> = Vec::with_capacity(2 + columns.len());
        fields.push(metric);
        fields.push(label);
        for (scope_type, scope_id) in &columns {
            // 値はその範囲に `metric` の行が無ければ空。
            fields.push(parsed.actual(scope_type, scope_id, metric).unwrap_or(""));
        }
        rows.push(csv_line(&fields));
    }
    let (metric, label) = PCT_ROW;
    let mut fields: Vec<&str> = Vec::with_capacity(2 + columns.len());
    fields.push(metric);
    fields.push(label);
    let values: Vec<String> = columns
        .iter()
        .map(|(scope_type, scope_id)| percent(&parsed, scope_type, scope_id))
        .collect();
    fields.extend(values.iter().map(String::as_str));
    rows.push(csv_line(&fields));

    Ok(Content { header, rows })
}

/// ユニットのフォルダの `progress.csv` を読む（見出しの列の名前で読む）。
///
/// - 必要な列のどれかが無ければエラー。
/// - 同じ範囲（`scope_type`・`scope_id`）で同じ `metric` の行が 2 つあればエラー。
fn parse_progress(progress: &Content) -> Result<UnitProgress> {
    // 見出しと行を 1 つの CSV として読む（行の文字列は元のまま）。
    let mut text = String::new();
    text.push_str(&progress.header);
    text.push('\n');
    for row in &progress.rows {
        text.push_str(row);
        text.push('\n');
    }

    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_reader(text.as_bytes());
    let headers = reader
        .headers()
        .map_err(|_| anyhow!("{PROGRESS_FILE} を読めません"))?
        .clone();

    // 読む列の位置（見出しの列の名前で決める）。
    let mut indexes: Vec<usize> = Vec::with_capacity(4);
    for column in [
        COLUMN_SCOPE_TYPE,
        COLUMN_SCOPE_ID,
        COLUMN_METRIC,
        COLUMN_ACTUAL,
    ] {
        let Some(index) = headers.iter().position(|field| field == column) else {
            bail!("{PROGRESS_FILE} に {column} の列がありません");
        };
        indexes.push(index);
    }

    let mut scopes: BTreeMap<(String, String), BTreeMap<String, String>> = BTreeMap::new();
    for record in reader.records() {
        let record = record.map_err(|_| anyhow!("{PROGRESS_FILE} を読めません"))?;
        let field = |index: usize| record.get(index).unwrap_or("");
        let values = scopes
            .entry((field(indexes[0]).to_string(), field(indexes[1]).to_string()))
            .or_default();
        if values
            .insert(field(indexes[2]).to_string(), field(indexes[3]).to_string())
            .is_some()
        {
            bail!("{PROGRESS_FILE} に同じ範囲と指標の行が 2 つあります");
        }
    }

    Ok(UnitProgress { scopes })
}

/// メンバーの列の並び（架電の多い順、同じなら `member_id` の順）。
///
/// 並ぶのは、そのフォルダの `progress.csv` に `scope_type = 'member'` の行が 1 行以上あるメンバー。
fn member_columns(progress: &UnitProgress) -> Vec<String> {
    let mut member_ids: Vec<String> = progress
        .scopes
        .keys()
        .filter(|(scope_type, scope_id)| scope_type == SCOPE_MEMBER && !scope_id.is_empty())
        .map(|(_, scope_id)| scope_id.clone())
        .collect();
    // `connected_calls` の行が無い・空・整数として読めないメンバーは 0 として並べる。
    member_ids.sort_by(|a, b| {
        connected_calls(progress, b)
            .cmp(&connected_calls(progress, a))
            .then_with(|| a.cmp(b))
    });
    member_ids
}

/// 並びに使う架電の数（行が無い・空・整数として読めなければ 0）。
fn connected_calls(progress: &UnitProgress, member_id: &str) -> i64 {
    progress
        .actual(SCOPE_MEMBER, member_id, METRIC_CONNECTED_CALLS)
        .and_then(parse_int)
        .unwrap_or(0)
}

/// 割合の行の値（`appointments ÷ connected_calls × 100` の小数 1 桁）。
///
/// どちらかの行が無い・空・整数として読めなければ空。0 で割るときも空
/// （`hubspot_per_zoom_pct` が `None` を返す）。
fn percent(progress: &UnitProgress, scope_type: &str, scope_id: &str) -> String {
    let connected = progress
        .actual(scope_type, scope_id, METRIC_CONNECTED_CALLS)
        .and_then(parse_int);
    let appointments = progress
        .actual(scope_type, scope_id, METRIC_APPOINTMENTS)
        .and_then(parse_int);
    match (connected, appointments) {
        (Some(connected), Some(appointments)) => {
            hubspot_per_zoom_pct(connected, appointments).unwrap_or_default()
        }
        _ => String::new(),
    }
}

/// 整数として読む（前後の空白は除く）。読めなければ `None`。
fn parse_int(value: &str) -> Option<i64> {
    value.trim().parse::<i64>().ok()
}
