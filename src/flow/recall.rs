//! 再架電日が来た取引を 3 つに分ける (D247)。
//!
//! - もう電話したのに、再架電日が古いまま → 担当に「再架電日を直す N 件」
//! - 30 日以内に来て、まだかけていない → 担当に、新しい順に 1 日の上限 (`daily_limit`) まで。残りは件数だけ
//! - 30 日より前で、まだかけていない → 事業部長に全部で 1 行
//!
//! 電話したかは、取引の架電日・最終架電日・最終コンタクト (再架電日の当日以降) で見る。担当者への通話だけに
//! 記録がある取引は「まだ」に入る (通話まで読むと 1 万件を超える取引で重いため。並びの画面は通話まで見る)。
//! 担当が退職・空の取引は、担当の付け直しの件数に入れる。
//!
//! 対象の取引を 1 日 1 回、周回のあとにまとめて読む (200 件に 1 回の Search)。担当者 1 人ずつ数えない。

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, FixedOffset, NaiveDate};

use super::detect::{jst, parse_hubspot_time, FlowRecord, OwnerInfo};
use super::read::{self, ReadStats, ORPHAN_EMPTY, ORPHAN_KIND, ORPHAN_RETIRED};
use super::rules::{Condition, Pipelines, RecordSource, ResolvedRule};
use super::FlowTask;
use crate::crm::call_queue::RECALL_RECENT_DAYS;
use crate::hubspot::{HubSpotClient, HubSpotError};

const OWNER: &str = "hubspot_owner_id";
/// 1 回に読む Search の上限 (200 件ずつで 3 万件)。超えたら途中までと知らせる
const MAX_PAGES: u32 = 150;

/// 分けた結果
#[derive(Debug, Clone, Default)]
pub(crate) struct Recall {
    /// 読んだ時刻
    pub at: Option<DateTime<FixedOffset>>,
    pub due: Vec<FlowRecord>,
    pub called: Vec<FlowRecord>,
    pub old: Vec<FlowRecord>,
    /// 担当者 ID → 今日の分に入れなかった件数
    pub left: HashMap<String, u32>,
    pub truncated: bool,
}

impl Recall {
    pub(crate) fn of(&self, s: RecordSource) -> &[FlowRecord] {
        match s {
            RecordSource::RecallCalled => &self.called,
            RecordSource::RecallOld => &self.old,
            _ => &self.due,
        }
    }

    /// 行に、残りの件数と、いつ数えたかを添える
    pub(crate) fn annotate(&self, source: RecordSource, tasks: &mut [FlowTask]) {
        let Some(at) = self.at else { return };
        for t in tasks {
            t.title = format!("{}（{}時点の件数）", t.title, at.format("%m/%d %H:%M"));
            let owner = super::members::parse_key(&t.key).map(|(_, o, _)| o.to_string());
            let left = owner.and_then(|o| self.left.get(&o)).copied();
            if let (RecordSource::RecallDue, Some(n)) = (source, left.filter(|n| *n > 0)) {
                t.action = format!("{}（今日の分です。ほかに残り {n} 件）", t.action);
            }
        }
    }
}

/// 対象の取引をまとめて読み、分ける
#[allow(clippy::too_many_arguments)]
pub(crate) async fn read(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    owners: &HashMap<String, OwnerInfo>,
    now: DateTime<FixedOffset>,
    cal: &super::detect::BusinessCalendar,
    lookback: u32,
    stats: &mut ReadStats,
) -> Result<Recall, HubSpotError> {
    let today = now.with_timezone(&jst()).date_naive();
    let mut one = rule.clone();
    one.rule.source = None;
    one.rule.aggregate = None;
    // 担当が空の取引も一緒に読む (付け直しの件数に入れる)
    (one.rule.conditions)
        .retain(|c| !matches!(c, Condition::NotEmpty { property } if property == OWNER));
    let (records, truncated) = read::read_many(
        client, &one, pipelines, today, cal, lookback, MAX_PAGES, stats,
    )
    .await?;
    let limit = rule.rule.daily_limit.unwrap_or(20) as usize;
    let mut out = split(records, &one.rule.show_properties, owners, today, limit);
    out.at = Some(now.with_timezone(&jst()));
    out.truncated = truncated;
    Ok(out)
}

/// 日付の項目 (日時なら日本時間の日)
fn day(r: &FlowRecord, p: &str) -> Option<NaiveDate> {
    let t = parse_hubspot_time(r.prop(p)?)?;
    Some(t.with_timezone(&jst()).date_naive())
}

/// 純粋関数: 読んだ取引を分ける。`called_props` は電話した日として見る項目
fn split(
    records: Vec<FlowRecord>,
    called_props: &[String],
    owners: &HashMap<String, OwnerInfo>,
    today: NaiveDate,
    limit: usize,
) -> Recall {
    let recall_prop = RecordSource::RecallDue.start_property();
    // 並びの画面と同じ境目 (今日を含む 30 日)
    let edge = today - chrono::Duration::days(RECALL_RECENT_DAYS - 1);
    let mut out = Recall::default();
    let mut open: BTreeMap<String, Vec<(NaiveDate, FlowRecord)>> = BTreeMap::new();
    for mut r in records {
        let Some(on) = day(&r, recall_prop).filter(|d| *d <= today) else {
            continue;
        };
        let called = called_props
            .iter()
            .filter_map(|p| day(&r, p))
            .any(|d| d >= on);
        // 1 万件を超えるので、判定と並べるのに要る項目だけを持つ
        r.props.retain(|k, _| k == OWNER || k == recall_prop);
        if on < edge && !called {
            out.old.push(r);
            continue;
        }
        let owner = r.prop(OWNER).map(str::to_string);
        let kind = match owner.as_deref() {
            None => Some(ORPHAN_EMPTY),
            Some(id) if !owners.get(id).is_some_and(|o| o.active) => Some(ORPHAN_RETIRED),
            _ => None,
        };
        // 担当が退職・空: 付け直しの件数に入れる (1 日の上限は付けない)
        if let Some(kind) = kind {
            r.props.remove(OWNER);
            r.props.insert(ORPHAN_KIND.into(), kind.into());
            out.due.push(r);
        } else if called {
            out.called.push(r);
        } else {
            (open.entry(owner.unwrap_or_default()).or_default()).push((on, r));
        }
    }
    for (owner, mut rows) in open {
        rows.sort_by(|a, b| (b.0, &a.1.id).cmp(&(a.0, &b.1.id)));
        let rest = rows.len().saturating_sub(limit);
        out.left.insert(owner, rest as u32);
        out.due.extend(rows.into_iter().take(limit).map(|(_, r)| r));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn rec(id: &str, owner: &str, props: &[(&str, &str)]) -> FlowRecord {
        let mut r = FlowRecord {
            id: id.into(),
            ..Default::default()
        };
        if !owner.is_empty() {
            r.props.insert(OWNER.into(), owner.into());
        }
        for (k, v) in props {
            r.props.insert((*k).into(), (*v).into());
        }
        r
    }

    fn owners() -> HashMap<String, OwnerInfo> {
        let o = |active| OwnerInfo {
            email: "a@example.com".into(),
            name: "A".into(),
            teams: vec![],
            active,
        };
        [("1".into(), o(true)), ("9".into(), o(false))].into()
    }

    #[test]
    fn 再架電日が来た取引を_かけた_まだ_古いに分ける() {
        let called: Vec<String> = ["risuto_kadennbi", "notes_last_contacted"]
            .map(String::from)
            .to_vec();
        let on = |v| ("risuto_saikadennbi", v);
        let records = vec![
            // 30 日以内でまだ (前の架電は再架電日より前)
            rec(
                "a",
                "1",
                &[on("2027-01-04"), ("risuto_kadennbi", "2026-12-01")],
            ),
            rec("b", "1", &[on("2026-12-20")]),
            rec("c", "1", &[on("2026-12-06")]), // ちょうど 30 日目 (1/4 を含む 30 日)
            // 30 日より前でまだ
            rec("d", "1", &[on("2026-12-05")]),
            // 当日以降に電話した (古くても「直す」に入る)
            rec(
                "e",
                "1",
                &[on("2026-10-01"), ("risuto_kadennbi", "2026-10-01")],
            ),
            // 日本時間では 12/21 の朝なので、電話した側
            rec(
                "f",
                "1",
                &[
                    on("2026-12-21"),
                    ("notes_last_contacted", "2026-12-20T23:00:00Z"),
                ],
            ),
            // 退職・空は付け直しへ
            rec("g", "9", &[on("2026-12-20")]),
            rec("h", "", &[on("2026-12-20")]),
            // まだ来ていない
            rec("i", "1", &[on("2027-01-05")]),
        ];
        let got = split(records, &called, &owners(), d("2027-01-04"), 2);
        let ids = |v: &[FlowRecord]| v.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        // 新しい順に 2 件まで、残り 1 件
        assert_eq!(ids(&got.due), ["g", "h", "a", "b"]);
        assert_eq!(got.left["1"], 1);
        assert_eq!(ids(&got.called), ["e", "f"]);
        assert_eq!(ids(&got.old), ["d"]);
        assert_eq!(got.due[0].prop(ORPHAN_KIND), Some(ORPHAN_RETIRED));
        assert_eq!(got.due[1].prop(ORPHAN_KIND), Some(ORPHAN_EMPTY));
    }
}
