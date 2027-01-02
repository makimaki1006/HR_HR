//! 3-3 目標の案: 直近 3 か月の実績の月平均を、部門 → ユニット → 個人に割る。
//!
//! - 月の最後の営業日の決まり (J01b、目標の月はその翌月) と、月初の決まり (J01、目標の月はその月) に出す。
//!   もとにするのは、その日のある月より前の 3 か月
//! - 元は毎朝の数 ([`crate::flow::numbers`])。無い・3 か月そろっていないときは「材料が無い」と出し、数を推測しない
//! - 毎朝の数の側に組織の対応表が無い (全員が 1 つの仮のチーム) 間は、確かめた所属、無ければ HubSpot のチームで
//!   仮にユニットに分け、仮と出す (仮の決め)
//! - 割り方は設定 `target_split`。どの段でも、下の合計が上の数と必ず合う (端数は大きい順に 1 ずつ足す)
//! - 人は名前の順に並べる。順位は作らない
//! - 書き込みはしない。`rikurozi_ops` の `targets.csv` と同じ形のファイルを渡す

use std::collections::BTreeMap;

use chrono::{Datelike, Months, NaiveDate};
use serde_json::json;

use super::settings::SettingSpec;
use super::switch::Switch;
use super::*;
use crate::flow::detect::OwnerInfo;
use crate::flow::read::{read_owners, ReadStats};
use crate::flow::{numbers, units};
use crate::rikurozi_ops::targets::{Actuals, MemberActual, METRICS};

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
    let next = u32::from(key.starts_with("J01b:"));
    Some((to - Months::new(3), to, to + Months::new(next)))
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
    /// 人に確かめてもらうこと (無ければ空)
    check: String,
    /// 取り込み用のファイルに入れるか
    in_file: bool,
}

/// 途中で入った・実績が止まった・抜けた人の印。`last` は期間の最後の月 (YYYY-MM)
fn check_of(m: &MemberActual, last: &str) -> String {
    let why = if m.left {
        "抜けた人です".to_string()
    } else if m.months.len() < 3 || m.months.last().is_none_or(|x| x != last) {
        format!("実績のある月は {} だけです", m.months.join("・"))
    } else {
        return String::new();
    };
    format!("{why}。割り当てを確かめてください")
}

/// 部門 1 つ分の案。行は 部門 → ユニット → その人たち の順。
/// 途中で入った人・実績が止まった人・抜けた人の分も、その人の行に出し、ほかの人には寄せない
fn plan(
    members: &[&MemberActual],
    department: &str,
    even: bool,
    last: &str,
) -> (Vec<Row>, Vec<String>) {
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
    let mut units: BTreeMap<(&str, &str), Vec<&MemberActual>> = BTreeMap::new();
    for m in members {
        units.entry((&m.unit_name, &m.unit_id)).or_default().push(m);
    }
    let gone = members.iter().filter(|m| m.left).count();
    if gone > 0 {
        warnings.push(format!(
            "抜けた人が {gone} 人います。その人の分はほかの人に寄せず、表に残しています（ファイルには、その人の行はありません）。割り当てを確かめてください"
        ));
    }
    let here = || members.iter().filter(|m| !m.left);
    let ended = |m: &MemberActual| m.months.last().is_none_or(|x| x != last);
    let stopped = here().filter(|m| ended(m)).count();
    if stopped > 0 {
        warnings.push(format!(
            "{last} の実績が無い人が {stopped} 人います（表に印）。案の数は変えていません。割り当てを確かめてください"
        ));
    }
    let short = here().filter(|m| !ended(m) && m.months.len() < 3).count();
    if short > 0 {
        warnings.push(format!(
            "実績のある月が 3 か月に満たない人が {short} 人います（表に印）。3 で割るので、案が低く出ます。割り当てを確かめてください"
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
            .map(|((_, ms), s)| {
                if even {
                    ms.iter().filter(|m| !m.left).count() as u64
                } else {
                    s[k]
                }
            })
            .collect();
        let parts = split(whole[k], &w);
        if whole[k] > 0 && w.iter().all(|w| *w == 0) {
            warnings.push(format!(
                "{}は、割る先の人がいないため、ユニットと個人に割っていません",
                METRICS[k].1
            ));
        }
        for (g, part) in parts.into_iter().enumerate() {
            unit_targets[g][k] = part;
            let w: Vec<u64> = groups[g]
                .1
                .iter()
                .map(|m| {
                    if even {
                        u64::from(!m.left)
                    } else {
                        m.totals[k]
                    }
                })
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
        check: String::new(),
        in_file: true,
    }];
    for (g, ((unit, unit_id), ms)) in groups.iter().enumerate() {
        let unit = if unit.is_empty() {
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
            check: String::new(),
            in_file: !unit_id.is_empty(),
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
                check: check_of(ms[i], last),
                in_file: !ms[i].left,
            });
        }
    }
    (rows, warnings)
}

/// `rikurozi_ops` の `targets.csv` の形
fn csv(rows: &[Row], month: &str) -> String {
    let mut out = String::from("month,scope_type,scope_id,metric,target_value\n");
    for r in rows.iter().filter(|r| r.in_file) {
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
    out.push_str("\t確かめる所");
    for r in rows {
        out.push_str(&format!("\n{}\t{}", clean(&r.unit), clean(&r.name)));
        for k in 0..METRICS.len() {
            out.push_str(&format!("\t{}\t{}", r.average[k], r.target[k]));
        }
        out.push('\t');
        out.push_str(&clean(&r.check));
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
    if !actuals.missing.is_empty() {
        let days: Vec<String> = actuals
            .missing
            .iter()
            .map(|(a, b)| {
                if a == b {
                    a.to_string()
                } else {
                    format!("{a}〜{b}")
                }
            })
            .collect();
        return Ok(no_material(
            &month,
            format!(
                "毎朝の数の取り込みが抜けている日があります: {}",
                days.join("、")
            ),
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
    let mut all_rows = Vec::new();
    let mut skipped = Vec::new();
    for (department, members) in by_department {
        let label = department_label(department);
        let have = actuals
            .months
            .iter()
            .filter(|(d, _)| d == department)
            .count();
        let title = format!("{month} の目標の案（{label}）");
        if have < 3 {
            skipped.push(label);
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
        let last_month = last.format("%Y-%m").to_string();
        let (rows, mut warnings) = plan(&members, department, even, &last_month);
        if let Some(n) = actuals.no_actuals.get(department) {
            warnings.push(format!(
                "所属はあるのに {period} の実績が 1 件も無い人が {n} 人います。表には入っていません"
            ));
        }
        out.push(FlowDraft {
            id: format!("targets_{department}"),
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
            ..Default::default()
        });
        all_rows.extend(rows);
    }
    if !all_rows.is_empty() {
        let mut warnings = vec![
            "取り込みは targets.csv という名前のファイルを読みます。名前を変えないでください。ファイルにある部門の、その月の目標を置き換えます".to_string(),
        ];
        if !skipped.is_empty() {
            warnings.push(format!(
                "{} は材料が無いため、ファイルに入っていません（その部門の今の目標は変わりません）",
                skipped.join("・")
            ));
        }
        out.push(FlowDraft {
            id: "targets_file".into(),
            kind: FlowDraftKind::File,
            title: format!("{month} の目標の取り込み用のファイル（全部の部門）"),
            warnings,
            files: vec![FlowDraftFile::new(
                "targets.csv",
                FlowFileKind::Csv,
                csv(&all_rows, &month).into_bytes(),
            )?],
            switch: Some(WRITE_TARGETS.read()),
            ..Default::default()
        });
    }
    Ok(out)
}

/// 毎朝の数の側に組織の対応表がまだ無いか (全員が 1 つのチームか、ユニットなし)
fn one_team(a: &Actuals) -> bool {
    a.members
        .windows(2)
        .all(|w| (&w[0].department, &w[0].unit_id) == (&w[1].department, &w[1].unit_id))
}

/// 仮のユニット: 確かめた所属、無ければ HubSpot のチーム。取り込みのファイルには、ユニットの行を入れない
/// (対応表に無いユニットなので)。分けられなければ、1 つのチームのまま出す
async fn provisional_units(a: &mut Actuals, ctx: &DraftCtx) -> Option<String> {
    let owners = match ctx.hubspot() {
        Ok(hs) => read_owners(hs, &mut ReadStats::default()).await.ok(),
        Err(_) => None,
    };
    let Some(owners) = owners else {
        return Some(
            "組織の対応表がまだ無く、HubSpot のチームも読めなかったため、全員を 1 つのチームとして出しています"
                .into(),
        );
    };
    let confirmed = match ctx.audit.clone() {
        Some(audit) => {
            let now = owners.clone();
            tokio::task::spawn_blocking(move || units::load(&audit, &now))
                .await
                .ok()
                .and_then(Result::ok)
        }
        None => None,
    };
    put_units(a, &owners, confirmed.as_ref());
    // 対応表が無い間は HubSpot の担当者の全員が「所属あり」になるので、実績の無い人の数は当てにならない (下の文だけを出す)
    a.no_actuals.clear();
    Some(
        "ユニットは仮です。組織の対応表がまだ無いため、管理画面で確かめた所属、無ければ HubSpot のチームで分けています。取り込み用のファイルには、ユニットの行は入っていません。実績が 1 件も無い人 (新しく入った人など) は、表に入っていません"
            .into(),
    )
}

fn put_units(
    a: &mut Actuals,
    owners: &std::collections::HashMap<String, OwnerInfo>,
    confirmed: Option<&units::Units>,
) {
    for m in &mut a.members {
        let hit = (m.owners.iter())
            .filter_map(|id| owners.get(id))
            .max_by_key(|o| o.active);
        // 毎朝の数の名前は「担当 番号」のままのことがあるので、HubSpot の名前にそろえる
        if let Some(o) = hit.filter(|o| !o.name.trim().is_empty()) {
            m.name = o.name.clone();
        }
        m.unit_id = String::new();
        m.unit_name = match hit {
            None => "HubSpot の担当者なし".into(),
            Some(o) => match confirmed.and_then(|u| u.unit_of(&o.email)) {
                Some(u) => u.to_string(),
                None if o.teams.is_empty() => "チームなし（仮）".into(),
                None => format!("{}（仮）", o.teams.join("・")),
            },
        };
        // 退職の日は毎朝の数に入っていないので、HubSpot で止めた人を抜けた人とみなす
        m.left |= hit.is_some_and(|o| !o.active);
    }
}

impl Drafter for Targets {
    fn id(&self) -> &'static str {
        "targets"
    }
    fn label(&self) -> &'static str {
        "目標の案"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J01b", "J01"]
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
            let unread = |e: String| {
                tracing::warn!(reason = %e, "flow: 目標の案の実績を読めませんでした");
                DraftError(if ctx.audit.is_none() {
                    "監査 DB につながっていないため、毎朝の数を読めませんでした".into()
                } else {
                    "毎朝の数を読めませんでした".into()
                })
            };
            let Some(source) = numbers::source(ctx.audit.as_ref()).await.map_err(unread)? else {
                return Ok(no_material(
                    &month,
                    "毎朝の数が、まだこのアプリに届いていません".into(),
                ));
            };
            let even = ctx.setting(&TARGET_SPLIT).as_str() == Some("even");
            let mut a = source
                .actuals(w.0, w.1, w.2)
                .await
                .map_err(|e| unread(e.to_string()))?;
            let note = if one_team(&a) {
                provisional_units(&mut a, ctx).await
            } else {
                None
            };
            let mut out = drafts(&a, w, even)?;
            for d in out.iter_mut().filter(|d| d.body_text.is_some()) {
                if let Some(n) = &note {
                    d.title = format!("{month} の目標の案（全員・仮のユニット）");
                    d.warnings.insert(0, n.clone());
                }
                if let (Some(until), Some(s)) = (source.until(), d.sources.first_mut()) {
                    s.label = format!("{}・{until} までの数", s.label);
                }
            }
            Ok(out)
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
            months: vec!["2026-09".into(), "2026-10".into(), "2026-11".into()],
            totals,
            owners: vec![],
        }
    }

    fn actuals(members: Vec<MemberActual>) -> Actuals {
        Actuals {
            months: ["2026-09", "2026-10", "2026-11"]
                .map(|x| ("fs".to_string(), x.to_string()))
                .to_vec(),
            members,
            ..Default::default()
        }
    }

    #[test]
    fn 月の最後の営業日から_前の3か月と翌月を決める() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        assert_eq!(
            window("J01b:cal:2026-12-28").unwrap(),
            (d("2026-09-01"), d("2026-12-01"), d("2027-01-01"))
        );
        // 月初の行は、その月の目標
        assert_eq!(window("J01:cal:2027-01-04").unwrap().2, d("2027-01-01"));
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
            let (rows, warnings) = plan(&refs, "fs", even, "2026-11");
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
            // 抜けた人の分は、その人の行に残す (均等割りでは 0)。ファイルには入れない
            let gone = rows.iter().find(|r| r.id == "4").unwrap();
            assert_eq!(gone.target[0], if even { 0 } else { 166 });
            assert!(!gone.in_file && gone.check.contains("抜けた人"));
            assert_eq!(warnings.len(), 2, "{warnings:?}");
        }
        // 実績の割合: 1 番の人は自分の月平均のまま (ほかの人の分は寄せない)
        let (rows, _) = plan(&refs, "fs", false, "2026-11");
        let one = rows.iter().find(|r| r.id == "1").unwrap();
        assert_eq!(one.target[0], 333);
        assert_eq!(one.average[0], 333);
    }

    #[test]
    fn 三か月そろわなければ数を出さず_そろえばファイルが取り込みの形になる() {
        let w = window("J01b:cal:2026-12-28").unwrap();
        let mut a = actuals(vec![m("1", "A", [300, 30, 3, 3, 3])]);
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        a.missing = vec![
            (day("2026-10-01"), day("2026-10-31")),
            (day("2026-11-30"), day("2026-11-30")),
        ];
        let d = drafts(&a, w, false).unwrap();
        assert!(d[0].warnings[0].contains("材料が無い") && d[0].files.is_empty());
        assert!(d[0].warnings[0].contains("2026-10-01〜2026-10-31、2026-11-30"));
        assert!(d[0].body_text.is_none());
        a.missing.clear();
        a.months.pop();
        let d = drafts(&a, w, false).unwrap();
        assert!(d[0].warnings[0].contains("2 か月しか") && d[0].body_text.is_none());
        a.months.push(("fs".into(), "2026-11".into()));
        let d = drafts(&a, w, false).unwrap();
        assert!(d[0].files.is_empty() && d[1].files[0].name == "targets.csv");
        let text = String::from_utf8(d[1].files[0].content().to_vec()).unwrap();
        assert!(text.starts_with(
            "month,scope_type,scope_id,metric,target_value\n2027-01,department,fs,calls,100\n"
        ));
        assert_eq!(text.lines().count(), 1 + 3 * 5);
        assert_eq!(d[0].audience, FlowAudience::Owner);
        assert!(d[0].would_write.is_empty() && d[0].would_send.is_empty());
    }

    #[test]
    fn 途中で入った人と実績が止まった人に印と人数を出し_ファイルは全部の部門で1つ() {
        let w = window("J01b:cal:2026-12-28").unwrap();
        let mut early = m("1", "A", [300, 0, 0, 0, 0]);
        early.months = vec!["2026-09".into()];
        let mut late = m("2", "A", [90, 0, 0, 0, 0]);
        late.months = vec!["2026-11".into()];
        let mut bpo = m("9", "C", [30, 0, 0, 0, 0]);
        bpo.department = "bpo".into();
        let mut a = actuals(vec![early, late, m("3", "A", [600, 0, 0, 0, 0]), bpo]);
        for x in ["2026-09", "2026-10", "2026-11"] {
            a.months.push(("bpo".into(), x.into()));
        }
        a.no_actuals.insert("fs".into(), 4);
        let d = drafts(&a, w, false).unwrap();
        assert_eq!(d.len(), 3);
        let fs = &d[1];
        let has = |s: &str| fs.warnings.iter().any(|w| w.contains(s));
        assert!(has("2026-11 の実績が無い人が 1 人"), "{:?}", fs.warnings);
        assert!(has("3 か月に満たない人が 1 人"));
        assert!(has("1 件も無い人が 4 人"));
        let table = fs.body_text.as_deref().unwrap();
        let line = |name: &str| table.lines().find(|l| l.contains(name)).unwrap();
        // 案の数は自分の月平均のまま
        assert!(line("見本1").starts_with("A\t見本1\t100\t100\t"));
        assert!(line("見本1").contains("2026-09 だけです。割り当てを確かめてください"));
        assert!(line("見本2").contains("2026-11 だけです"));
        assert!(line("見本3").ends_with('\t'));
        let text = String::from_utf8(d[2].files[0].content().to_vec()).unwrap();
        assert!(
            text.contains("department,fs,calls,330") && text.contains("department,bpo,calls,10")
        );
        // 材料の無い部門はファイルに入れず、そう出す
        a.months.retain(|(d, x)| d != "bpo" || x != "2026-10");
        let d = drafts(&a, w, false).unwrap();
        assert!(d[2].warnings[1].contains("BPO は材料が無い"));
    }

    /// 手元の毎朝の数の DB で、合計が部門の平均と合うかを見る (数は出さない)。
    /// `RIKUROZI_OPS_DB_PATH=... cargo test --lib 本物の数で -- --ignored --nocapture`
    #[test]
    #[ignore = "手元の DB が要る"]
    fn 本物の数で合計が合う() {
        let w = window("J01b:cal:2026-12-28").unwrap();
        let a = crate::rikurozi_ops::targets::read_actuals(
            &crate::rikurozi_ops::targets::db_path_from_env().expect("RIKUROZI_OPS_DB_PATH"),
            &w.0.to_string(),
            &w.1.to_string(),
            &w.2.to_string(),
        )
        .unwrap();
        let refs: Vec<_> = a.members.iter().filter(|m| m.department == "fs").collect();
        let (rows, warnings) = plan(&refs, "fs", false, "2026-11");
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
