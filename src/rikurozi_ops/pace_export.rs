//! 予実の遅れの印と、メンバーが自分の数と比べる値を CSV に書き出す（RL35）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL35-pace-alerts-and-benchmarks.md`
//! 決定: 予実の遅れの印とメンバーの比べる値を書き出すことはタスクの依頼（設計役）。
//!       メンバーの比べる値は `docs/architecture/rikurozi-ops-jan-mock-plan.md` §5 の項目 6
//!       （メンバーは自分の数だけ）を広げる。設計役の案（オーナー未合意、名前は出さない）。
//!       判定の決まり・比べる相手の決め方・分位の計算・設定の既定も設計役の案（オーナー未合意）。
//!       値の既定は `migrations/0025_pace_alerts_benchmarks.sql` の設定の行（行を変えれば戻せる）。
//!
//! - `pace_alerts.csv`: `progress.csv`（RL14）と同じ行に、遅れの印（`status`）と不足の数を足す。
//!   月の目標が空の間は印が出ない（`no_target`）。目標が入れば、コードを変えずに印が出る。
//! - `benchmarks.csv`: メンバー 1 人 × 指標 1 つの行に、同じ部署の中央の値と上位 4 分の 1 の値を添える。
//!   行は `scope_type = member` なので、`export-views`（RL21）はその人のフォルダにだけ置く（ほかの人の ID は出ない）。
//! - DB には書かない。書き出したファイルは手元にだけ置く（`data/rikurozi_ops/` の下かリポジトリの外。コミットしない）。
//! - DB を読む処理と、純粋な計算（判定・分位・CSV の 1 行）を分ける。
//! - RL38（2026-12-21 オーナー決定）: 比べる値は既定で止める（`benchmark.enabled` = `0`）。部署は
//!   設定 `benchmark.department_source` で、部署分けの表（`table`。表に無い人は比べる相手に入れない）か
//!   所属のユニットの部署（`org`、RL35 の作り）から取る。設定の名前は設計役の案（オーナー未合意）。

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use super::benchmark_departments;
use super::consumption::parse_day;
use super::db::sqlite_reason;
use super::readonly::is_non_negative_integer;
use super::summary_export::{csv_line, pace_target, parse_month, METRIC_ORDER};

/// 書き出した結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaceExport {
    /// `pace_alerts.csv` の行の数（見出しを除く）。
    pub rows: usize,
    /// `status = behind` の行の数。
    pub behind: usize,
    /// `status = no_target` の行の数。
    pub no_target: usize,
    /// `benchmarks.csv` の行の数（見出しを除く）。
    pub benchmarks: usize,
    /// 部署分けの表の確かめ（RL38b）。比べる値を出し、部署を表から取るときだけ `Some`。
    pub departments_check: Option<DepartmentsCheck>,
}

/// 部署分けの表の確かめ（RL38b）。表は取り込んだ時点の `member_id` で持つので、
/// 組織の対応表を入れ直して `member_id` が変わると、新しい ID の人は黙って「表に無い」になる。
/// その食い違いに気づけるよう、件数だけを出す（名前・ID は出さない）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepartmentsCheck {
    /// この月のメンバーの行がある人のうち、部署分けの表に無い人の数。
    pub not_in_table: usize,
    /// 部署分けの表の人のうち、今の対応表（`ops_member_identities`）に 1 行も無い人の数。
    pub table_stale: usize,
}

impl DepartmentsCheck {
    /// CLI の出力に足す部分（先頭の空白つき）。
    pub fn to_suffix(&self) -> String {
        format!(
            " not_in_table={} table_stale={}",
            self.not_in_table, self.table_stale
        )
    }
}

/// 書くファイルの名前。途中で失敗したときに、この 2 つを消す。
const FILE_NAMES: [&str; 2] = ["pace_alerts.csv", "benchmarks.csv"];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

const ALERTS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,shortfall,status,business_day_seq,business_days_in_month,note";
const BENCHMARKS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,department,peer_count,peer_median,peer_top_quartile,gap_to_median,gap_to_top_quartile,note";

/// 設定のキー（[仮] の値。RL35）。
const KEY_ALERT_METRICS: &str = "pace.alert_metrics";
const KEY_BENCHMARK_ENABLED: &str = "benchmark.enabled";
const KEY_BENCHMARK_METRICS: &str = "benchmark.metrics";
const KEY_BENCHMARK_MIN_PEERS: &str = "benchmark.min_peers";
/// 比べる値の部署をどこから取るか（RL38）。`table` は部署分けの表、`org` は所属のユニットの部署（RL35）。
const KEY_BENCHMARK_DEPARTMENT_SOURCE: &str = "benchmark.department_source";

/// 部署が分からない人の `note`（RL35）。
const NOTE_NO_DEPARTMENT: &str = "部署が分からないので出さない";
/// 部署分けの表に無い人の `note`（RL38。`benchmark.department_source = table` のとき）。
const NOTE_NOT_IN_TABLE: &str = "部署分けの表に無いので出さない";

/// `benchmark.min_peers` に入れられる最も小さい値（設計役の案、オーナー未合意。RL35 のレビュー）。
///
/// 2 人の部署では中央の値（2 人の平均）から自分の数を引くと相手の数が分かり、3 人の部署では
/// 中央の値が 2 番目の人の数そのもので、上位 4 分の 1 の値（2 番目と 3 番目の平均）からほかの人の数が分かる。
/// 4 人でも中央の値・上位 4 分の 1 の値と自分の数から残りの人の数を絞り込める。
/// 設定を下げただけで漏れないよう、5 より小さい値はエラーにする（上げるのは自由）。
/// 5 人でも中央の値は 3 番目の人の数そのもの、上位 4 分の 1 の値は 4 番目の人の数そのものになる
/// （名前は出ないが、順位をお互いに知っている部署なら誰の数か読める）。この点はオーナーに聞く。
pub(crate) const MIN_PEERS_FLOOR: usize = 5;

/// `note` の文（設計役の案）。
const NOTE_NOT_CHECKED: &str = "判定しない指標（設定 pace.alert_metrics）";
const NOTE_NO_TARGET: &str = "月の目標が無いので判定しない（目標が入れば判定する）";

/// 予実の 3 つの範囲（`scope_type` の並びの順）。ビューの名前と、範囲の ID の列（RL14 と同じ）。
const SCOPES: [(&str, &str, &str); 3] = [
    ("member", "ops_v_member_monthly_progress", "member_id"),
    ("unit", "ops_v_unit_monthly_progress", "unit_id"),
    (
        "department",
        "ops_v_department_monthly_progress",
        "department",
    ),
];

/// 遅れの判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaceStatus {
    /// 実績がその日までに届いていたい数を下回る。
    Behind,
    /// 届いている（同じ値も含む）。
    OnPace,
    /// 月の目標が無い・その月の営業日が 0 で判定できない。
    NoTarget,
    /// 設定 `pace.alert_metrics` に無い指標。
    NotChecked,
}

impl PaceStatus {
    /// CSV の `status` の値。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            PaceStatus::Behind => "behind",
            PaceStatus::OnPace => "on_pace",
            PaceStatus::NoTarget => "no_target",
            PaceStatus::NotChecked => "not_checked",
        }
    }

    /// CSV の `note` の値。
    fn note(self) -> &'static str {
        match self {
            PaceStatus::NotChecked => NOTE_NOT_CHECKED,
            PaceStatus::NoTarget => NOTE_NO_TARGET,
            PaceStatus::Behind | PaceStatus::OnPace => "",
        }
    }
}

/// 月次の予実の 1 行（DB から読んだもの）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProgressInput {
    pub(crate) scope_type: String,
    /// 決まらないときは `None`（CSV では空。並びでは先頭）。
    pub(crate) scope_id: Option<String>,
    pub(crate) metric: String,
    pub(crate) actual: i64,
    pub(crate) target: Option<i64>,
}

/// メンバー 1 人の、`as_of` の部署と指標ごとの実績。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemberActuals {
    pub(crate) member_id: String,
    /// `as_of` の所属のユニットの部署、無ければメンバーの部署。どれも分からなければ `None`。
    pub(crate) department: Option<String>,
    /// 指標 → `as_of` の累積（行の無い指標は入らない＝0）。
    pub(crate) actuals: BTreeMap<String, i64>,
}

impl MemberActuals {
    /// どれかの指標で 1 以上ある（比べる相手に入る）か。
    fn is_active(&self) -> bool {
        self.actuals.values().any(|v| *v >= 1)
    }

    fn actual(&self, metric: &str) -> i64 {
        self.actuals.get(metric).copied().unwrap_or(0)
    }
}

/// `benchmarks.csv` の 1 行。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BenchmarkRow {
    pub(crate) member_id: String,
    pub(crate) metric: String,
    pub(crate) actual: i64,
    pub(crate) department: Option<String>,
    pub(crate) peer_count: usize,
    /// 人数が下限より少ない・部署が分からないときは `None`。
    pub(crate) peer_median: Option<f64>,
    pub(crate) peer_top_quartile: Option<f64>,
    pub(crate) note: String,
}

/// 設定（RL35）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaceSettings {
    pub(crate) alert_metrics: BTreeSet<String>,
    pub(crate) benchmark_enabled: bool,
    pub(crate) benchmark_metrics: BTreeSet<String>,
    pub(crate) min_peers: usize,
    /// 比べる値の部署を部署分けの表から取るか（RL38。`false` は所属のユニットの部署）。
    pub(crate) departments_from_table: bool,
}

/// 予実の遅れの印と比べる値を、`out_dir` に 2 つの CSV として書き出す。
///
/// - `month` は `YYYY-MM`、`as_of` は `YYYY-MM-DD`。`as_of` が `month` の中でなければエラー。
///   `as_of` が `ops_calendar_days` に無ければエラー。形が違えばエラー（`export-summary` と同じ）。
/// - 設定（`pace.alert_metrics`・`benchmark.*`）の行が無い・形が違えばエラー。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
/// - DB には書かない。途中でエラーになったら、書きかけのファイルを消す。
/// - 2 つのファイルは UTF-8・見出しあり・カンマ区切り。先頭に BOM を付ける。
pub fn export_pace(
    conn: &Connection,
    month: &str,
    as_of: &str,
    out_dir: &Path,
) -> Result<PaceExport> {
    let month_day = parse_month(month)?;
    let month = month_day.format("%Y-%m").to_string();
    let as_of_day = parse_day(as_of)?;
    let as_of = as_of_day.format("%Y-%m-%d").to_string();
    if as_of_day.format("%Y-%m").to_string() != month {
        bail!("as_of（{as_of}）が month（{month}）の中にありません");
    }

    let in_calendar: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_calendar_days WHERE day = ?1)",
            params![as_of],
            |row| row.get(0),
        )
        .map_err(|e| anyhow!("暦を読めません（{}）", sqlite_reason(&e)))?;
    if !in_calendar {
        bail!("暦に {as_of} がありません");
    }

    // 出力先は何か書く前に確かめる（何かあればエラーで、何も書かない）。
    check_out_dir(out_dir)?;

    // 読む（ここでエラーになっても、まだ何も書いていない）。
    let labels = metric_labels(conn)?;
    let known: BTreeSet<String> = labels.keys().cloned().collect();
    let settings = read_settings(conn, &known)?;
    let (business_day_seq, business_days_in_month) = business_day_progress(conn, &as_of)?;
    let progress = read_progress(conn, &as_of)?;
    // 比べる値の部署（RL38）: 部署分けの表か、所属のユニットの部署（RL35）。
    let departments = if settings.departments_from_table {
        benchmark_departments::read_departments(conn)?
            .into_iter()
            .collect::<HashMap<_, _>>()
    } else {
        read_member_departments(conn, &as_of)?
    };

    // 計算する（純粋な計算）。
    let alert_lines = alert_lines(
        &progress,
        &settings.alert_metrics,
        &labels,
        business_day_seq,
        business_days_in_month,
    )?;
    let members = member_actuals(&progress, &departments);
    let benchmarks = if !settings.benchmark_enabled {
        Vec::new()
    } else if settings.departments_from_table {
        build_benchmarks_with_note(
            &members,
            &settings.benchmark_metrics,
            settings.min_peers,
            NOTE_NOT_IN_TABLE,
        )
    } else {
        build_benchmarks(&members, &settings.benchmark_metrics, settings.min_peers)
    };
    let departments_check = if settings.benchmark_enabled && settings.departments_from_table {
        Some(DepartmentsCheck {
            not_in_table: members.iter().filter(|m| m.department.is_none()).count(),
            table_stale: benchmark_departments::count_stale(conn)?,
        })
    } else {
        None
    };
    let benchmark_lines = benchmarks
        .iter()
        .map(|row| benchmark_line(row, &labels))
        .collect::<Result<Vec<_>>>()?;

    let behind = alert_lines
        .iter()
        .filter(|(status, _)| *status == PaceStatus::Behind)
        .count();
    let no_target = alert_lines
        .iter()
        .filter(|(status, _)| *status == PaceStatus::NoTarget)
        .count();

    // 書く。途中で失敗したら、書きかけのファイルを消す（自分で作ったディレクトリも消す）。
    let created_dir = !out_dir.exists();
    let alerts: Vec<String> = alert_lines.into_iter().map(|(_, line)| line).collect();
    if let Err(e) = write_all(out_dir, &alerts, &benchmark_lines) {
        for name in FILE_NAMES {
            let _ = fs::remove_file(out_dir.join(name));
        }
        if created_dir {
            let _ = fs::remove_dir(out_dir);
        }
        return Err(e);
    }

    Ok(PaceExport {
        rows: alerts.len(),
        behind,
        no_target,
        benchmarks: benchmark_lines.len(),
        departments_check,
    })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 遅れの判定（上から順に最初に当たるもの）。
///
/// - 判定しない指標 → `NotChecked`（目標があっても）
/// - 目標か「その日までに届いていたい数」が空 → `NoTarget`
/// - `actual < pace_target` → `Behind`（同じ値は遅れでない）
/// - それ以外 → `OnPace`
pub(crate) fn pace_status(
    checked: bool,
    actual: i64,
    target: Option<i64>,
    pace: Option<i64>,
) -> PaceStatus {
    if !checked {
        return PaceStatus::NotChecked;
    }
    let (Some(_), Some(pace)) = (target, pace) else {
        return PaceStatus::NoTarget;
    };
    if actual < pace {
        PaceStatus::Behind
    } else {
        PaceStatus::OnPace
    }
}

/// 分位 `p`（0〜1）を線形補間で求める（表計算の `QUARTILE.INC` と同じ。位置 = p × (人数 − 1)）。
///
/// 並んでいない値も受け付ける。空なら `None`。
pub(crate) fn quantile(values: &[i64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let position = p * (sorted.len() - 1) as f64;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    let fraction = position - lower as f64;
    let low = sorted[lower] as f64;
    let high = sorted[upper] as f64;
    Some(low + (high - low) * fraction)
}

/// 小数 1 桁に四捨五入した文字列（`12.0` のように必ず 1 桁。`-0.0` は出さない）。
pub(crate) fn one_decimal(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{rounded:.1}")
}

/// `scope_type` の並びの順（`member` → `unit` → `department`）。
fn scope_rank(scope_type: &str) -> usize {
    SCOPES
        .iter()
        .position(|(name, _, _)| *name == scope_type)
        .unwrap_or(SCOPES.len())
}

/// 指標の並びの順（`METRIC_ORDER` の順。知らない指標は後ろに、名前の順）。
fn metric_rank(metric: &str) -> usize {
    METRIC_ORDER
        .iter()
        .position(|name| *name == metric)
        .unwrap_or(METRIC_ORDER.len())
}

/// 予実の行を `progress.csv` と同じ順（`scope_type` → `scope_id` → `metric`）に並べ替える。
pub(crate) fn sort_progress(rows: &mut [ProgressInput]) {
    rows.sort_by(|a, b| {
        scope_rank(&a.scope_type)
            .cmp(&scope_rank(&b.scope_type))
            .then_with(|| {
                a.scope_id
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.scope_id.as_deref().unwrap_or(""))
            })
            .then_with(|| metric_rank(&a.metric).cmp(&metric_rank(&b.metric)))
            .then_with(|| a.metric.cmp(&b.metric))
    });
}

/// 予実の遅れの判定の 1 行（RL44 の見張りが使う。`pace_alerts.csv` と同じ判定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaceRow {
    pub(crate) scope_type: String,
    pub(crate) scope_id: Option<String>,
    pub(crate) metric: String,
    pub(crate) metric_label: String,
    pub(crate) actual: i64,
    pub(crate) pace: Option<i64>,
    pub(crate) status: PaceStatus,
}

/// `as_of` の予実の遅れの判定（RL44）。`export_pace` と同じ設定・同じ判定で、ファイルには書かない。
///
/// `as_of` が暦に無いときはエラー（`export_pace` と同じ）。
pub(crate) fn pace_rows(conn: &Connection, as_of: &str) -> Result<Vec<PaceRow>> {
    let labels = metric_labels(conn)?;
    let known: BTreeSet<String> = labels.keys().cloned().collect();
    let settings = read_settings(conn, &known)?;
    let (business_day_seq, business_days_in_month) = business_day_progress(conn, as_of)?;
    let progress = read_progress(conn, as_of)?;
    let mut out = Vec::with_capacity(progress.len());
    for row in progress {
        let pace = pace_target(row.target, business_day_seq, business_days_in_month);
        let status = pace_status(
            settings.alert_metrics.contains(&row.metric),
            row.actual,
            row.target,
            pace,
        );
        let metric_label = labels.get(&row.metric).cloned().unwrap_or_default();
        out.push(PaceRow {
            scope_type: row.scope_type,
            scope_id: row.scope_id,
            metric: row.metric,
            metric_label,
            actual: row.actual,
            pace,
            status,
        });
    }
    Ok(out)
}

/// `pace_alerts.csv` の行（判定と、CSV の 1 行）。`progress` は並べ替え済みのもの。
fn alert_lines(
    progress: &[ProgressInput],
    alert_metrics: &BTreeSet<String>,
    labels: &HashMap<String, String>,
    business_day_seq: i64,
    business_days_in_month: i64,
) -> Result<Vec<(PaceStatus, String)>> {
    let mut lines = Vec::with_capacity(progress.len());
    for row in progress {
        let label = labels.get(&row.metric).ok_or_else(|| {
            anyhow!(
                "指標の名前が ops_metrics にありません（metric = {}）",
                row.metric
            )
        })?;
        let pace = pace_target(row.target, business_day_seq, business_days_in_month);
        let status = pace_status(
            alert_metrics.contains(&row.metric),
            row.actual,
            row.target,
            pace,
        );
        let shortfall = match (status, pace) {
            (PaceStatus::Behind, Some(pace)) => (pace - row.actual).to_string(),
            _ => String::new(),
        };
        let actual = row.actual.to_string();
        let target = row.target.map(|v| v.to_string()).unwrap_or_default();
        let pace = pace.map(|v| v.to_string()).unwrap_or_default();
        let seq = business_day_seq.to_string();
        let days = business_days_in_month.to_string();
        let line = csv_line(&[
            &row.scope_type,
            row.scope_id.as_deref().unwrap_or(""),
            &row.metric,
            label,
            &actual,
            &target,
            &pace,
            &shortfall,
            status.as_str(),
            &seq,
            &days,
            status.note(),
        ]);
        lines.push((status, line));
    }
    Ok(lines)
}

/// メンバーの行（`scope_type = member` で `scope_id` が空でない行）を、人ごとにまとめる（`member_id` の順）。
pub(crate) fn member_actuals(
    progress: &[ProgressInput],
    departments: &HashMap<String, String>,
) -> Vec<MemberActuals> {
    let mut by_member: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
    for row in progress {
        if row.scope_type != "member" {
            continue;
        }
        let Some(member_id) = row.scope_id.as_deref() else {
            continue;
        };
        by_member
            .entry(member_id.to_string())
            .or_default()
            .insert(row.metric.clone(), row.actual);
    }
    by_member
        .into_iter()
        .map(|(member_id, actuals)| MemberActuals {
            department: departments.get(&member_id).cloned(),
            member_id,
            actuals,
        })
        .collect()
}

/// メンバー × 指標の比べる値を作る（`member_id` → `METRIC_ORDER` の順）。
///
/// - 比べる相手: 同じ部署の人のうち、どれかの指標で 1 以上ある人（本人も条件に合えば入る）。
/// - 部署が分からない人は、比べる相手を持たない（`peer_count` 0・値は空）。
/// - 比べる相手が `min_peers` より少なければ値は空で、`note` に理由を書く。
pub(crate) fn build_benchmarks(
    members: &[MemberActuals],
    metrics: &BTreeSet<String>,
    min_peers: usize,
) -> Vec<BenchmarkRow> {
    build_benchmarks_with_note(members, metrics, min_peers, NOTE_NO_DEPARTMENT)
}

/// `build_benchmarks` と同じ。部署が分からない人の `note` を `missing_note` にする（RL38）。
pub(crate) fn build_benchmarks_with_note(
    members: &[MemberActuals],
    metrics: &BTreeSet<String>,
    min_peers: usize,
    missing_note: &str,
) -> Vec<BenchmarkRow> {
    let mut ordered: Vec<&String> = metrics.iter().collect();
    ordered.sort_by(|a, b| metric_rank(a).cmp(&metric_rank(b)).then_with(|| a.cmp(b)));

    // 部署 → 比べる相手（動いている人）。
    let mut peers: BTreeMap<&str, Vec<&MemberActuals>> = BTreeMap::new();
    for member in members {
        if let Some(department) = member.department.as_deref() {
            if member.is_active() {
                peers.entry(department).or_default().push(member);
            }
        }
    }

    let mut rows = Vec::new();
    for member in members {
        let group: &[&MemberActuals] = member
            .department
            .as_deref()
            .and_then(|d| peers.get(d))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for metric in &ordered {
            let values: Vec<i64> = group.iter().map(|peer| peer.actual(metric)).collect();
            let (peer_median, peer_top_quartile, note) = if member.department.is_none() {
                (None, None, missing_note.to_string())
            } else if values.len() < min_peers {
                (
                    None,
                    None,
                    format!("比べる相手が {min_peers} 人より少ないので出さない"),
                )
            } else {
                (
                    quantile(&values, 0.5),
                    quantile(&values, 0.75),
                    String::new(),
                )
            };
            rows.push(BenchmarkRow {
                member_id: member.member_id.clone(),
                metric: (*metric).clone(),
                actual: member.actual(metric),
                department: member.department.clone(),
                peer_count: values.len(),
                peer_median,
                peer_top_quartile,
                note,
            });
        }
    }
    rows
}

/// `benchmarks.csv` の 1 行。
pub(crate) fn benchmark_line(
    row: &BenchmarkRow,
    labels: &HashMap<String, String>,
) -> Result<String> {
    let label = labels.get(&row.metric).ok_or_else(|| {
        anyhow!(
            "指標の名前が ops_metrics にありません（metric = {}）",
            row.metric
        )
    })?;
    let actual = row.actual.to_string();
    let peer_count = row.peer_count.to_string();
    let median = row.peer_median.map(one_decimal).unwrap_or_default();
    let top = row.peer_top_quartile.map(one_decimal).unwrap_or_default();
    let gap_median = row
        .peer_median
        .map(|v| one_decimal(row.actual as f64 - v))
        .unwrap_or_default();
    let gap_top = row
        .peer_top_quartile
        .map(|v| one_decimal(row.actual as f64 - v))
        .unwrap_or_default();
    Ok(csv_line(&[
        "member",
        &row.member_id,
        &row.metric,
        label,
        &actual,
        row.department.as_deref().unwrap_or(""),
        &peer_count,
        &median,
        &top,
        &gap_median,
        &gap_top,
        &row.note,
    ]))
}

/// 指標のリストの設定（カンマ区切り）を読む。前後の空白を除き、空の要素は無視する。
/// `ops_metrics` に無い指標があればエラー（入力の値は出さず、キーだけ出す）。
pub(crate) fn parse_metric_list(
    key: &str,
    value: &str,
    known: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    let mut metrics = BTreeSet::new();
    for item in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if !known.contains(item) {
            bail!("設定 {key} に ops_metrics に無い指標があります");
        }
        metrics.insert(item.to_string());
    }
    Ok(metrics)
}

// ---------------------------------------------------------------------------
// DB を読む
// ---------------------------------------------------------------------------

/// 出力先の検査。存在しないか、空のディレクトリなら良い。何かあればエラー。
fn check_out_dir(out_dir: &Path) -> Result<()> {
    if !out_dir.exists() {
        return Ok(());
    }
    if !out_dir.is_dir() {
        bail!("出力先がディレクトリではありません");
    }
    let mut entries = fs::read_dir(out_dir).map_err(|_| anyhow!("出力先を読めません"))?;
    if entries.next().is_some() {
        bail!("出力先が空ではありません");
    }
    Ok(())
}

/// 設定の値を 1 つ読む（行が無ければエラー）。
fn read_setting(conn: &Connection, key: &str) -> Result<String> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("設定 {key} を読めません（{}）", sqlite_reason(&e)))?;
    value.ok_or_else(|| anyhow!("設定 {key} がありません。init-db を流してください"))
}

/// RL35 の設定を読む。行が無い・形が違えばエラー。
fn read_settings(conn: &Connection, known: &BTreeSet<String>) -> Result<PaceSettings> {
    let alert_metrics = parse_metric_list(
        KEY_ALERT_METRICS,
        &read_setting(conn, KEY_ALERT_METRICS)?,
        known,
    )?;
    let benchmark_enabled = match read_setting(conn, KEY_BENCHMARK_ENABLED)?.as_str() {
        "1" => true,
        "0" => false,
        _ => bail!("設定 {KEY_BENCHMARK_ENABLED} の形が違います（0 か 1 で指定してください）"),
    };
    let benchmark_metrics = parse_metric_list(
        KEY_BENCHMARK_METRICS,
        &read_setting(conn, KEY_BENCHMARK_METRICS)?,
        known,
    )?;
    let min_peers_raw = read_setting(conn, KEY_BENCHMARK_MIN_PEERS)?;
    let min_peers = if is_non_negative_integer(&min_peers_raw) {
        min_peers_raw
            .parse::<usize>()
            .ok()
            .filter(|v| *v >= MIN_PEERS_FLOOR)
    } else {
        None
    };
    let Some(min_peers) = min_peers else {
        bail!(
            "設定 {KEY_BENCHMARK_MIN_PEERS} の形が違います（{MIN_PEERS_FLOOR} 以上の整数で指定してください。少ないとほかの人の数が計算で分かるため）"
        );
    };
    let departments_from_table = match read_setting(conn, KEY_BENCHMARK_DEPARTMENT_SOURCE)?.as_str() {
        "table" => true,
        "org" => false,
        _ => bail!(
            "設定 {KEY_BENCHMARK_DEPARTMENT_SOURCE} の形が違います（table か org で指定してください）"
        ),
    };
    Ok(PaceSettings {
        alert_metrics,
        benchmark_enabled,
        benchmark_metrics,
        min_peers,
        departments_from_table,
    })
}

/// 指標の名前（`ops_metrics.label`）。
fn metric_labels(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn
        .prepare("SELECT metric, label FROM ops_metrics")
        .map_err(|e| anyhow!("指標の名前を読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map(params![], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| anyhow!("指標の名前を読めません（{}）", sqlite_reason(&e)))?;
    let mut labels = HashMap::new();
    for row in rows {
        let (metric, label) =
            row.map_err(|e| anyhow!("指標の名前を読めません（{}）", sqlite_reason(&e)))?;
        labels.insert(metric, label);
    }
    Ok(labels)
}

/// `as_of` の営業日進捗（その日までの営業日数と、その月の中の営業日数）。
fn business_day_progress(conn: &Connection, as_of: &str) -> Result<(i64, i64)> {
    conn.query_row(
        "SELECT business_day_seq, business_days_in_month
           FROM ops_v_business_day_progress WHERE day = ?1",
        params![as_of],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .map_err(|e| anyhow!("営業日進捗を読めません（{}）", sqlite_reason(&e)))
}

/// 3 つの月次進捗のビューの `day = as_of` の行（`progress.csv` と同じ順に並べ替えたもの）。
fn read_progress(conn: &Connection, as_of: &str) -> Result<Vec<ProgressInput>> {
    let mut rows = Vec::new();
    for (scope_type, view, id_column) in SCOPES {
        // ビューと列の名前はここで決めた固定の値だけ（入力は束縛変数で渡す）。
        let sql = format!("SELECT {id_column}, metric, actual, target FROM {view} WHERE day = ?1");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| anyhow!("月次の予実を読めません（{}）", sqlite_reason(&e)))?;
        let found = stmt
            .query_map(params![as_of], |row| {
                Ok(ProgressInput {
                    scope_type: scope_type.to_string(),
                    scope_id: row.get(0)?,
                    metric: row.get(1)?,
                    actual: row.get(2)?,
                    target: row.get(3)?,
                })
            })
            .map_err(|e| anyhow!("月次の予実を読めません（{}）", sqlite_reason(&e)))?;
        for row in found {
            rows.push(row.map_err(|e| anyhow!("月次の予実を読めません（{}）", sqlite_reason(&e)))?);
        }
    }
    sort_progress(&mut rows);
    Ok(rows)
}

/// メンバーの `as_of` の部署（所属のユニットの部署、所属が無ければメンバーの部署）。
///
/// `ops_v_department_monthly_progress` と同じ決め方（`COALESCE(u.department, mb.department)`）。
pub(crate) fn read_member_departments(
    conn: &Connection,
    as_of: &str,
) -> Result<HashMap<String, String>> {
    let mut stmt = conn
        .prepare(
            "SELECT mb.member_id, COALESCE(u.department, mb.department)
               FROM ops_members mb
               LEFT JOIN ops_unit_memberships um
                 ON um.member_id = mb.member_id
                AND um.valid_from <= ?1
                AND (um.valid_to IS NULL OR um.valid_to > ?1)
               LEFT JOIN ops_units u ON u.unit_id = um.unit_id",
        )
        .map_err(|e| anyhow!("メンバーの部署を読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map(params![as_of], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|e| anyhow!("メンバーの部署を読めません（{}）", sqlite_reason(&e)))?;
    let mut departments = HashMap::new();
    for row in rows {
        let (member_id, department) =
            row.map_err(|e| anyhow!("メンバーの部署を読めません（{}）", sqlite_reason(&e)))?;
        if let Some(department) = department {
            departments.insert(member_id, department);
        }
    }
    Ok(departments)
}

// ---------------------------------------------------------------------------
// 書く
// ---------------------------------------------------------------------------

fn write_all(out_dir: &Path, alerts: &[String], benchmarks: &[String]) -> Result<()> {
    fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作れません"))?;
    write_csv(&out_dir.join(FILE_NAMES[0]), ALERTS_HEADER, alerts)?;
    write_csv(&out_dir.join(FILE_NAMES[1]), BENCHMARKS_HEADER, benchmarks)?;
    Ok(())
}

fn write_csv(path: &Path, header: &str, lines: &[String]) -> Result<()> {
    let mut content = Vec::with_capacity(BOM.len() + header.len() + 1);
    content.extend_from_slice(BOM);
    content.extend_from_slice(header.as_bytes());
    content.push(b'\n');
    for line in lines {
        content.extend_from_slice(line.as_bytes());
        content.push(b'\n');
    }
    fs::write(path, content).map_err(|_| anyhow!("ファイルを書けません"))
}
