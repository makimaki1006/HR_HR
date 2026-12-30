//! 3-3 目標の案: 直近 3 か月の実績の月平均を、部門 → ユニット → 個人に割る。
//!
//! - 月の最後の営業日の決まり (J01b) に出す。目標の月はその翌月、もとにするのは、その日のある月より前の 3 か月
//! - 元は毎朝の数の DB (`RIKUROZI_OPS_DB_PATH`)。無い・3 か月そろっていないときは「材料が無い」と出し、数を推測しない
//! - 割り方は設定 `target_split`。どの段でも、下の合計が上の数と必ず合う (端数は大きい順に 1 ずつ足す)
//! - 人は名前の順に並べる。順位は作らない
//! - 書き込みはしない。`rikurozi_ops` の `targets.csv` と同じ形のファイルを渡す

use std::collections::BTreeMap;

use chrono::{Datelike, Months, NaiveDate};
use serde_json::{json, Value};

use super::settings::SettingSpec;
use super::switch::Switch;
use super::*;
use crate::rikurozi_ops::targets::{
    db_path_from_env, read_actuals, Actuals, MemberActual, METRICS,
};

pub static DRAFTER: Targets = Targets;
/// 毎朝の数の DB に書く道がまだ無いので、開けられない
static WRITE_TARGETS: Switch = Switch::off_only("FLOW_WRITE_TARGETS");

pub static TARGET_SPLIT: SettingSpec = SettingSpec {
    key: "target_split",
    label: "目標の割り方（actual_share = 直近 3 か月の実績の割合、even = 人数で均等）",
    default: || json!("actual_share"),
    check: |v| match v.as_str() {
        Some("actual_share" | "even") => Ok(()),
        _ => Err("actual_share か even にしてください".into()),
    },
};

pub struct Targets;

/// この「やること」の回の日から、もとにする 3 か月の初日と、終わり (= 回の日の月の初日)、目標の月の初日
fn window(key: &str) -> Option<(NaiveDate, NaiveDate, NaiveDate)> {
    let day = NaiveDate::parse_from_str(key.rsplit(':').next()?, "%Y-%m-%d").ok()?;
    let to = day.with_day(1)?;
    Some((to - Months::new(3), to, to + Months::new(1)))
}

/// `total` を重みで割る。合計は必ず `total` (重みが全部 0 なら割れないので全部 0)。
/// 端数は、切り捨てた分の大きい順、同じなら前の順に 1 ずつ足す
fn split(total: u64, weights: &[u64]) -> Vec<u64> {
    let sum: u128 = weights.iter().map(|w| u128::from(*w)).sum();
    if sum == 0 {
        return vec![0; weights.len()];
    }
    let parts: Vec<u128> = weights
        .iter()
        .map(|w| u128::from(total) * u128::from(*w))
        .collect();
    let mut out: Vec<u64> = parts.iter().map(|p| (p / sum) as u64).collect();
    let mut left = total - out.iter().sum::<u64>();
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|i| (std::cmp::Reverse(parts[*i] % sum), *i));
    for i in order {
        if left == 0 {
            break;
        }
        out[i] += 1;
        left -= 1;
    }
    out
}

/// 3 か月の合計 → 1 か月あたり (四捨五入)
fn monthly(total: u64) -> u64 {
    (total * 2 + 3) / 6
}

fn department_label(d: &str) -> &str {
    match d {
        "fs" => "FS",
        "bpo" => "BPO",
        "cs" => "CS",
        other => other,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Row {
    /// `department` / `unit` / `member`
    scope: &'static str,
    id: String,
    unit: String,
    name: String,
    average: [u64; 5],
    target: [u64; 5],
}

/// 部門 1 つ分の案。行は 部門 → ユニット → その人たち の順
fn plan(members: &[&MemberActual], department: &str, even: bool) -> (Vec<Row>, Vec<String>) {
    let mut warnings = Vec::new();
    let sum = |ms: &[&MemberActual]| {
        let mut t = [0u64; 5];
        for m in ms {
            for (a, b) in t.iter_mut().zip(m.totals) {
                *a += b;
            }
        }
        t
    };
    let whole = sum(members).map(monthly);
    // 抜けた人の分も部門の数には入れ、今いる人に割る
    let mut units: BTreeMap<(&str, &str), Vec<&MemberActual>> = BTreeMap::new();
    for m in members.iter().filter(|m| !m.left) {
        units.entry((&m.unit_name, &m.unit_id)).or_default().push(m);
    }
    let gone = members.iter().filter(|m| m.left).count();
    if gone > 0 {
        warnings.push(format!(
            "抜けた {gone} 人の実績は、部門の数に入れて、今いる人に割りました"
        ));
    }
    if units.contains_key(&("", "")) {
        warnings.push(
            "ユニットの決まっていない人がいます。ファイルには、その人の行はありますがユニットの行はありません"
                .into(),
        );
    }
    let groups: Vec<_> = units.into_iter().collect();
    // 指標ごとに ユニット → 人 と割る
    let unit_sums: Vec<[u64; 5]> = groups.iter().map(|(_, ms)| sum(ms)).collect();
    let mut unit_targets = vec![[0u64; 5]; groups.len()];
    let mut person_targets: Vec<Vec<[u64; 5]>> = groups
        .iter()
        .map(|(_, ms)| vec![[0; 5]; ms.len()])
        .collect();
    for k in 0..METRICS.len() {
        let w: Vec<u64> = groups
            .iter()
            .zip(&unit_sums)
            .map(|((_, ms), s)| if even { ms.len() as u64 } else { s[k] })
            .collect();
        let parts = split(whole[k], &w);
        if whole[k] > 0 && w.iter().all(|w| *w == 0) {
            warnings.push(format!(
                "{}は、今いる人の実績が無いため、ユニットと個人に割っていません",
                METRICS[k].1
            ));
        }
        for (g, part) in parts.into_iter().enumerate() {
            unit_targets[g][k] = part;
            let w: Vec<u64> = groups[g]
                .1
                .iter()
                .map(|m| if even { 1 } else { m.totals[k] })
                .collect();
            for (p, v) in split(part, &w).into_iter().enumerate() {
                person_targets[g][p][k] = v;
            }
        }
    }
    let mut rows = vec![Row {
        scope: "department",
        id: department.to_string(),
        unit: String::new(),
        name: "部門の合計".into(),
        average: whole,
        target: whole,
    }];
    for (g, ((unit, unit_id), ms)) in groups.iter().enumerate() {
        let unit = if unit_id.is_empty() {
            "（ユニット未定）"
        } else {
            unit
        };
        rows.push(Row {
            scope: "unit",
            id: unit_id.to_string(),
            unit: unit.to_string(),
            name: "ユニットの合計".into(),
            average: unit_sums[g].map(monthly),
            target: unit_targets[g],
        });
        let mut people: Vec<usize> = (0..ms.len()).collect();
        people.sort_by_key(|i| (&ms[*i].name, &ms[*i].member_id));
        for i in people {
            rows.push(Row {
                scope: "member",
                id: ms[i].member_id.clone(),
                unit: unit.to_string(),
                name: ms[i].name.clone(),
                average: ms[i].totals.map(monthly),
                target: person_targets[g][i],
            });
        }
    }
    (rows, warnings)
}

/// `rikurozi_ops` の `targets.csv` の形
fn csv(rows: &[Row], month: &str) -> String {
    let mut out = String::from("month,scope_type,scope_id,metric,target_value\n");
    for r in rows.iter().filter(|r| !r.id.is_empty()) {
        for (k, (metric, _)) in METRICS.iter().enumerate() {
            out.push_str(&format!(
                "{month},{},{},{metric},{}\n",
                r.scope, r.id, r.target[k]
            ));
        }
    }
    out
}

/// 画面の表とコピー用 (タブ区切り。1 行目が見出し)
fn table(rows: &[Row]) -> String {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    let mut out = String::from("ユニット\t名前");
    for (_, label) in METRICS {
        out.push_str(&format!("\t{label} 月平均\t{label} 案"));
    }
    for r in rows {
        out.push_str(&format!("\n{}\t{}", clean(&r.unit), clean(&r.name)));
        for k in 0..METRICS.len() {
            out.push_str(&format!("\t{}\t{}", r.average[k], r.target[k]));
        }
    }
    out
}

fn no_material(month: &str, why: String) -> Vec<FlowDraft> {
    vec![FlowDraft {
        id: "targets".into(),
        title: format!("{month} の目標の案"),
        warnings: vec![format!("材料が無いため、案を作っていません。{why}")],
        ..Default::default()
    }]
}

fn drafts(
    actuals: &Actuals,
    (from, to, target): (NaiveDate, NaiveDate, NaiveDate),
    even: bool,
) -> Result<Vec<FlowDraft>, DraftError> {
    let month = target.format("%Y-%m").to_string();
    let last = to - chrono::Duration::days(1);
    let period = format!("{}〜{}", from.format("%Y-%m"), last.format("%Y-%m"));
    if actuals.covered_from.is_empty()
        || actuals.covered_from > from.to_string()
        || actuals.covered_until < last.to_string()
    {
        return Ok(no_material(
            &month,
            format!("毎朝の数の取り込みが、{period} の全部の日には済んでいません"),
        ));
    }
    let mut by_department: BTreeMap<&str, Vec<&MemberActual>> = BTreeMap::new();
    for m in &actuals.members {
        by_department.entry(&m.department).or_default().push(m);
    }
    if by_department.is_empty() {
        return Ok(no_material(&month, format!("{period} の実績がありません")));
    }
    let mut out = Vec::new();
    for (department, members) in by_department {
        let label = department_label(department);
        let have = actuals
            .months
            .iter()
            .filter(|(d, _)| d == department)
            .count();
        let title = format!("{month} の目標の案（{label}）");
        if have < 3 {
            out.push(FlowDraft {
                id: format!("targets_{department}"),
                title,
                warnings: vec![format!(
                    "材料が無いため、案を作っていません。{period} のうち、実績のある月が {have} か月しかありません"
                )],
                ..Default::default()
            });
            continue;
        }
        let (rows, warnings) = plan(&members, department, even);
        out.push(FlowDraft {
            id: format!("targets_{department}"),
            kind: FlowDraftKind::File,
            title,
            body_text: Some(table(&rows)),
            warnings,
            sources: vec![FlowDraftSource {
                label: format!(
                    "毎朝の数の {period} の実績（割り方: {}）",
                    if even {
                        "人数で均等"
                    } else {
                        "実績の割合"
                    }
                ),
                ..Default::default()
            }],
            files: vec![FlowDraftFile::new(
                format!("targets_{department}_{month}.csv"),
                FlowFileKind::Csv,
                csv(&rows, &month).into_bytes(),
            )?],
            switch: Some(WRITE_TARGETS.read()),
            ..Default::default()
        });
    }
    Ok(out)
}

impl Drafter for Targets {
    fn id(&self) -> &'static str {
        "targets"
    }
    fn label(&self) -> &'static str {
        "目標の案"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J01b"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&TARGET_SPLIT]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let w = window(&task.key)
                .ok_or_else(|| DraftError("このやることの日付を読めません".into()))?;
            let month = w.2.format("%Y-%m").to_string();
            let Some(path) = db_path_from_env() else {
                return Ok(no_material(
                    &month,
                    "毎朝の数は、まだこのアプリから読めません".into(),
                ));
            };
            let even = ctx.setting(&TARGET_SPLIT) .as_str() == Some("even");
            let read = tokio::task::spawn_blocking(move || {
                read_actuals(&path, &w.0.to_string(), &w.1.to_string(), &w.2.to_string())
            })
            .await;
            match read {
                Ok(Ok(a)) => drafts(&a, w, even),
                e => {
                    if let Ok(Err(e)) = e {
                        tracing::warn!(reason = %e, "flow: 目標の案の実績を読めませんでした");
                    }
                    Err(DraftError("毎朝の数を読めませんでした".into()))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, unit: &str, totals: [u64; 5]) -> MemberActual {
        MemberActual {
            member_id: id.into(),
            name: format!("見本{id}"),
            department: "fs".into(),
            unit_id: unit.into(),
            unit_name: unit.into(),
            left: false,
            totals,
        }
    }

    fn actuals(members: Vec<MemberActual>) -> Actuals {
        Actuals {
            covered_from: "2026-09-01".into(),
            covered_until: "2026-12-30".into(),
            months: ["2026-09", "2026-10", "2026-11"]
                .map(|x| ("fs".to_string(), x.to_string()))
                .to_vec(),
            members,
        }
    }

    #[test]
    fn 月の最後の営業日から_前の3か月と翌月を決める() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        assert_eq!(
            window("J01b:cal:2026-12-28").unwrap(),
            (d("2026-09-01"), d("2026-12-01"), d("2027-01-01"))
        );
        assert!(window("J01b").is_none());
    }

    #[test]
    fn 下の合計は上の数といつも合う() {
        let mut left = m("4", "B", [500, 9, 5, 2, 1]);
        left.left = true;
        let ms = [
            m("1", "A", [1000, 100, 7, 3, 0]),
            m("2", "A", [333, 50, 2, 1, 1]),
            m("3", "B", [200, 1, 1, 0, 0]),
            left,
            m("5", "", [10, 0, 0, 0, 0]),
        ];
        let refs: Vec<_> = ms.iter().collect();
        for even in [false, true] {
            let (rows, warnings) = plan(&refs, "fs", even);
            // 部門の数は 3 か月の月平均 (2043 / 3)
            assert_eq!(rows[0].target, [681, 53, 5, 2, 1]);
            for k in 0..5 {
                let total = |scope: &str| -> u64 {
                    rows.iter()
                        .filter(|r| r.scope == scope)
                        .map(|r| r.target[k])
                        .sum()
                };
                assert_eq!(total("unit"), rows[0].target[k], "{even} {k}");
                assert_eq!(total("member"), rows[0].target[k], "{even} {k}");
            }
            assert!(!rows.iter().any(|r| r.id == "4"));
            assert_eq!(warnings.len(), 2, "{warnings:?}");
        }
        // 実績の割合: A の 1 番の人は 1000 / 1543 (今いる人の合計) × 681
        let (rows, _) = plan(&refs, "fs", false);
        let one = rows.iter().find(|r| r.id == "1").unwrap();
        assert_eq!(one.target[0], 441);
        assert_eq!(one.average[0], 333);
    }

    #[test]
    fn 三か月そろわなければ数を出さず_そろえばファイルが取り込みの形になる() {
        let w = window("J01b:cal:2026-12-28").unwrap();
        let mut a = actuals(vec![m("1", "A", [300, 30, 3, 3, 3])]);
        a.covered_until = "2026-11-29".into();
        let d = drafts(&a, w, false).unwrap();
        assert!(d[0].warnings[0].contains("材料が無い") && d[0].files.is_empty());
        assert!(d[0].body_text.is_none());
        a.covered_until = "2026-11-30".into();
        a.months.pop();
        let d = drafts(&a, w, false).unwrap();
        assert!(d[0].warnings[0].contains("2 か月しか") && d[0].body_text.is_none());
        a.months.push(("fs".into(), "2026-11".into()));
        let d = drafts(&a, w, false).unwrap();
        let text = String::from_utf8(d[0].files[0].content().to_vec()).unwrap();
        assert!(text.starts_with(
            "month,scope_type,scope_id,metric,target_value\n2027-01,department,fs,calls,100\n"
        ));
        assert_eq!(text.lines().count(), 1 + 3 * 5);
        assert_eq!(d[0].audience, FlowAudience::Owner);
        assert!(d[0].would_write.is_empty() && d[0].would_send.is_empty());
    }

    /// 手元の毎朝の数の DB で、合計が部門の平均と合うかを見る (数は出さない)。
    /// `RIKUROZI_OPS_DB_PATH=... cargo test --lib 本物の数で -- --ignored --nocapture`
    #[test]
    #[ignore = "手元の DB が要る"]
    fn 本物の数で合計が合う() {
        let w = window("J01b:cal:2026-12-28").unwrap();
        let a = read_actuals(
            &db_path_from_env().expect("RIKUROZI_OPS_DB_PATH"),
            &w.0.to_string(),
            &w.1.to_string(),
            &w.2.to_string(),
        )
        .unwrap();
        let refs: Vec<_> = a.members.iter().filter(|m| m.department == "fs").collect();
        let (rows, warnings) = plan(&refs, "fs", false);
        for k in 0..5 {
            for scope in ["unit", "member"] {
                let s: u64 = rows
                    .iter()
                    .filter(|r| r.scope == scope)
                    .map(|r| r.target[k])
                    .sum();
                assert_eq!(s, rows[0].target[k], "{} {scope}", METRICS[k].1);
            }
        }
        let d = drafts(&a, w, false).unwrap();
        println!(
            "下書き {} 件・行 {}・注意 {}・材料あり {}",
            d.len(),
            rows.len(),
            warnings.len(),
            d.iter().any(|d| !d.files.is_empty())
        );
    }
}
