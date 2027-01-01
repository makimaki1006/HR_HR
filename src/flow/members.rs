//! 件数だけの「やること」の行 (配ったリスト J04・預かり J03・失注から戻す J11 など) に入っている取引。
//!
//! 画面で行を開いたときだけ、その行を数えたのと同じ決まりで HubSpot を読む (読むだけ)。
//! 見せる相手は行と同じ (その行の担当と管理者)。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::Serialize;
use serde_json::{json, Value};
use ts_rs::TS;

use super::detect::{
    carry_split_day, detect, jst, parse_hubspot_time, BusinessCalendar, DetectCtx, CARRIED_SUFFIX,
    TOTAL_KEY,
};
use super::read::{plan, read_rule, ReadStats};
use super::rules::{resolve, Aggregate, Condition, FlowConfig, Pipelines, ResolvedRule};
use super::worker::is_carried;
use super::FlowTask;
use crate::hubspot::HubSpotClient;

/// 並べる件数
pub const SHOWN: usize = 50;

/// `GET /api/flow/tasks/{key}/members` の応答。
#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
pub struct FlowMembersResponse {
    /// いま当てはまる件数 (行の件数は数えた時点のものなので、違うことがある)
    pub total: u32,
    /// 途中までしか読めていない (`total` はもっと多い)
    pub truncated: bool,
    /// 始まりの古いものから 50 件まで
    pub items: Vec<FlowMember>,
    /// 架電禁止の会社でないかを確かめられなかった取引の数 (並べず、`total` にも入れない。D152)
    pub unverified: u32,
    /// 1 行にまとめた行の中のまとまり (リストを預かっている人ごと・決まりごと)。無ければ欄ごと省く
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<super::volume::FlowMemberPart>>")]
    pub parts: Vec<super::volume::FlowMemberPart>,
}

/// 件数の行に入っている取引 1 件
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct FlowMember {
    pub id: String,
    pub title: String,
    /// 始まりの日 (YYYY-MM-DD、JST)
    pub since: String,
    pub hubspot_url: String,
    /// かける前に確かめること (「再契約の先」の一覧と同じ注意。無ければ空。D150・D152)
    pub note: String,
}

/// 担当が空の取引の行の key で、担当者 ID の代わりに入る文字
const NO_OWNER: &str = "none";

/// 件数の行の key: (決まりID, 担当者ID か "none" か "all" (全部で 1 行), 動かし始める前からの分か)
pub fn parse_key(key: &str) -> Option<(&str, &str, bool)> {
    let (rule, rest) = key
        .split_once(":owner:")
        .or_else(|| key.split_once(":holding:"))?;
    // 月に 1 回の行は、key に月が付く (D248)
    let rest = rest.split(super::detect::MONTH_ON).next().unwrap_or(rest);
    let (owner, carried) = match rest.strip_suffix(CARRIED_SUFFIX) {
        Some(o) => (o, true),
        None => (rest, false),
    };
    let ok = [NO_OWNER, TOTAL_KEY].contains(&owner)
        || (!owner.is_empty() && owner.bytes().all(|b| b.is_ascii_digit()));
    ok.then_some((rule, owner, carried))
}

/// 担当ごとにまとめる決まりを、この担当の 1 件ずつの決まりにする
fn per_deal(rule: &ResolvedRule, owner: &str) -> Option<ResolvedRule> {
    let mut one = rule.clone();
    one.rule.aggregate = None;
    // 全部で 1 行の決まりは、担当で絞らない
    if owner == TOTAL_KEY {
        return Some(one);
    }
    let property = rule.rule.aggregate_owner_property()?.to_string();
    // 担当を名指しするので「担当が空でない」は要らない (HubSpot の条件は 1 まとまり 6 個まで)
    one.rule
        .conditions
        .retain(|c| !matches!(c, Condition::NotEmpty { property: p } if *p == property));
    one.rule.conditions.push(match owner {
        NO_OWNER => Condition::Empty { property },
        id => Condition::Eq {
            property,
            value: id.into(),
        },
    });
    Some(one)
}

/// 行に入っている取引を読む。`Err` は人に見せる文
pub async fn read(
    client: &HubSpotClient,
    cfg: &FlowConfig,
    pipelines: &Pipelines,
    key: &str,
    portal_id: &str,
    now: DateTime<FixedOffset>,
    prev: Option<std::sync::Arc<Vec<super::detect::FlowRecord>>>,
    retired: &[String],
) -> Result<FlowMembersResponse, String> {
    const NO_LIST: &str = "この行は、取引を 1 件ずつ並べられません";
    let (id, owner, carried) = parse_key(key).ok_or(NO_LIST)?;
    let (rules, _) = resolve(cfg, pipelines);
    let find = |id: &str| rules.iter().find(|r| r.rule.id == id);
    let rule = find(id)
        .and_then(|r| match &r.rule.holding {
            // 預かりは、件数をもらう決まりの取引を並べる
            Some(h) if r.rule.aggregate == Some(Aggregate::Holding) => find(&h.from),
            _ => Some(r),
        })
        .ok_or(NO_LIST)?;
    let counted = matches!(
        rule.rule.aggregate,
        Some(Aggregate::Owner | Aggregate::CountTotal)
    );
    // 前からの分を分けない行
    let whole = rule.old_of.is_some();
    let mut one = per_deal(rule, owner).ok_or(NO_LIST)?;
    // 「前から残っている分」の担当が空の行には、退職した人の分も入っている (D263)
    if rule.old_of.is_some() && owner == NO_OWNER {
        if let (Some(empty), Some(property)) = (
            one.rule.conditions.pop(),
            rule.rule.aggregate_owner_property(),
        ) {
            let retired = Condition::In {
                property: property.to_string(),
                values: retired.to_vec(),
            };
            one.rule.conditions.push(Condition::AnyOf {
                conditions: vec![empty, retired],
            });
        }
    }
    let (days, yearly) = cfg.holiday_set();
    let cal = BusinessCalendar::new(days, yearly);
    let failed = |e: crate::hubspot::HubSpotError| {
        tracing::warn!(rule = %id, error_kind = e.error_kind(), "flow: 件数の行の取引を読めませんでした");
        "HubSpot を読めませんでした。少し待ってから、もう一度開いてください".to_string()
    };
    // 退職した人の名前のまま・担当が空の取引の行 (D193) は、数えたときと同じ条件で両方を並べる
    let orphans = owner == NO_OWNER
        && (rule.rule.assignee.iter()).any(|a| matches!(a, super::rules::Assignee::Instead(_)));
    if counted && orphans {
        return search_orphans(
            client, rule, pipelines, cfg, &cal, carried, portal_id, now, retired,
        )
        .await
        .map_err(failed);
    }
    if counted {
        return search(client, &one, pipelines, cfg, &cal, carried, portal_id, now)
            .await
            .map_err(failed);
    }
    let mut stats = ReadStats::default();
    let mut unverified = 0;
    let mut read = if rule.rule.source.is_some() {
        // HubSpot の検索の決まりでない行は、数えたときの記録をそのまま並べる
        let records = prev
            .as_deref()
            .ok_or("いま数え直しています。少し待ってから、もう一度開いてください")?;
        super::read::RuleRead {
            records: records.clone(),
            ..Default::default()
        }
    } else {
        read_rule(
            client,
            &one,
            pipelines,
            now.date_naive(),
            &cal,
            cfg.lookback_days,
            &mut stats,
        )
        .await
        .map_err(failed)?
    };
    // 「再契約の先」の決まりで外す決まり (J11・J25。D152) と、架電禁止の会社を外す決まり (D202) は、周回と同じ答えで外す。
    // 周回の答えを使い、答えの無い取引だけを確かめる (この人の分だけなので、全部を確かめる)
    if one.rule.checks_no_call() {
        let n = read.records.len();
        let wb = super::worker::apply_winback(
            client,
            &one,
            &mut read.records,
            prev.as_deref().map(Vec::as_slice),
            now,
            now.date_naive(),
            &cal,
            &cfg.no_call_stages,
            cfg.lookback_days,
            n,
            &mut stats,
        )
        .await;
        // 確かめられた取引だけを並べ、確かめられなかった取引は件数だけを返す (確かめていない会社は並べない)
        unverified = (wb.unread + wb.pending) as u32;
    }
    let notes: HashMap<String, String> = (read.records.iter())
        .filter_map(|r| {
            let n = r.prop(super::detect::WINBACK_NOTES)?;
            Some((r.id.clone(), n.to_string()))
        })
        .collect();
    let ctx = DetectCtx {
        now,
        cal: &cal,
        roles: &cfg.roles,
        role_candidates: &cfg.role_candidates,
        owners: &HashMap::new(),
        fallback_email: "",
        portal_id,
        done: &HashSet::new(),
        marked: &Default::default(),
        default_lookback_days: cfg.lookback_days,
        go_live: cfg.go_live_date,
    };
    let mut rows: Vec<FlowTask> = detect(&one, &read.records, &ctx).tasks;
    // 毎日・毎月数え直す行は「前から残っているもの」に分けていない (D247・D248)
    let recall = rule.rule.source.filter(|s| s.is_recall());
    if !whole && recall.is_none() && rule.rule.month_from_day.is_none() {
        rows.retain(|t| is_carried(t, cfg.go_live_date) == carried);
    }
    rows.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    if recall == Some(super::rules::RecordSource::RecallDue) {
        rows.reverse();
    }
    Ok(FlowMembersResponse {
        total: rows.len() as u32,
        truncated: read.truncated,
        unverified,
        items: rows
            .into_iter()
            .take(SHOWN)
            .map(|t| FlowMember {
                since: t.started_at.chars().take(10).collect(),
                note: notes.get(&t.object_id).cloned().unwrap_or_default(),
                id: t.object_id,
                title: t.title,
                hubspot_url: t.hubspot_url,
            })
            .collect(),
        ..Default::default()
    })
}

/// 退職した人の名前のまま (100 人ずつ) と、担当が空 (作成日から) の取引を、件数を数えたときと同じ条件で並べる (D193)
#[allow(clippy::too_many_arguments)]
async fn search_orphans(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    cfg: &FlowConfig,
    cal: &BusinessCalendar,
    _carried: bool,
    portal_id: &str,
    now: DateTime<FixedOffset>,
    retired: &[String],
) -> Result<FlowMembersResponse, crate::hubspot::HubSpotError> {
    let Some(property) = rule.rule.aggregate_owner_property().map(str::to_string) else {
        return Ok(FlowMembersResponse::default());
    };
    // 退職した人の分も担当が空の分も、始まりの下限なしで (件数と同じ)
    let since = NaiveDate::from_ymd_opt(2000, 1, 1).unwrap_or_default();
    let whole_days = (now.date_naive() - since).num_days().max(0) as u32;
    let mut parts: Vec<ResolvedRule> = Vec::new();
    for chunk in retired.chunks(100) {
        let mut one = rule.clone();
        one.rule.aggregate = None;
        one.rule.lookback_days = Some(whole_days);
        one.rule.rows_since = None;
        one.rule
            .conditions
            .retain(|c| !matches!(c, Condition::NotEmpty { property: p } if *p == property));
        one.rule.conditions.push(Condition::In {
            property: property.clone(),
            values: chunk.to_vec(),
        });
        parts.push(one);
    }
    // 担当が空の取引は、担当が付いたことが無いことがあるので作成日から
    if let Some(mut one) = per_deal(rule, NO_OWNER) {
        // 差し替えるのは、始まりが担当の付いた日の決まり (J04) だけ (件数と同じ)
        if rule.rule.starts_at_owner_assigned() {
            one.rule.start_property = Some(rule.rule.object.created_property().to_string());
        }
        one.rule.lookback_days = Some(whole_days);
        one.rule.rows_since = None;
        parts.push(one);
    }
    // 退職・空の行は「前から残っているもの」に分けない (件数と同じ)
    let mut whole = cfg.clone();
    whole.go_live_date = None;
    let mut out = FlowMembersResponse::default();
    for one in &parts {
        let r = search(client, one, pipelines, &whole, cal, false, portal_id, now).await?;
        out.total += r.total;
        out.truncated |= r.truncated;
        out.items.extend(r.items);
    }
    out.items.sort_by(|a, b| a.since.cmp(&b.since));
    out.items.truncate(SHOWN);
    Ok(out)
}

/// 担当ごとの件数の決まり (1 人で数千件ある) は、全部は読まずに先の [`SHOWN`] 件と total だけを読む
#[allow(clippy::too_many_arguments)]
async fn search(
    client: &HubSpotClient,
    one: &ResolvedRule,
    pipelines: &Pipelines,
    cfg: &FlowConfig,
    cal: &BusinessCalendar,
    carried: bool,
    portal_id: &str,
    now: DateTime<FixedOffset>,
) -> Result<FlowMembersResponse, crate::hubspot::HubSpotError> {
    let mut out = FlowMembersResponse::default();
    let Some(p) = plan(
        one,
        pipelines,
        now.date_naive(),
        cal,
        cfg.lookback_days,
        false,
    ) else {
        return Ok(out);
    };
    // 件数を数えるときと同じ境目で、動かし始める前からの分と新しい分を分ける
    let split = carry_split_day(one, cfg.go_live_date, cal)
        .filter(|_| one.old_of.is_none() && one.rule.month_from_day.is_none())
        .map(day_start_ms);
    let (lo, hi) = match split {
        Some(s) if carried => (p.lo_ms, p.hi_ms.min(s - 1)),
        Some(s) => (p.lo_ms.max(s), p.hi_ms),
        None => (p.lo_ms, p.hi_ms),
    };
    if lo > hi {
        return Ok(out);
    }
    let object = one.rule.object;
    let title = object.title_property();
    for sp in &p.searches {
        for g in &sp.groups {
            // 件数と同じまとまり (古い分を数えない線も同じ。D273)
            let groups = super::read::counted_groups(one, now.date_naive(), sp, g, lo, hi);
            if groups.is_empty() {
                continue;
            }
            let props: Vec<&str> = title.into_iter().chain([g.time_prop.as_str()]).collect();
            let v = client
                .search(
                    object.api_name(),
                    json!({
                        "filterGroups": groups,
                        "properties": props,
                        "sorts": [{ "propertyName": g.time_prop, "direction": "ASCENDING" }],
                        "limit": SHOWN,
                    }),
                )
                .await?;
            out.total += v.get("total").and_then(Value::as_u64).unwrap_or(0) as u32;
            for r in v
                .get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let prop = |k: &str| {
                    r.pointer(&format!("/properties/{k}"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                };
                let Some(id) = r.get("id").and_then(Value::as_str) else {
                    continue;
                };
                out.items.push(FlowMember {
                    id: id.to_string(),
                    title: match (object, title.map(prop).unwrap_or_default().trim()) {
                        (super::rules::ObjectKind::Applicant, _) => format!("応募 {id}"),
                        (_, "") => format!("取引 {id}"),
                        (_, t) => t.to_string(),
                    },
                    since: parse_hubspot_time(prop(&g.time_prop))
                        .map(|t| t.with_timezone(&jst()).format("%Y-%m-%d").to_string())
                        .unwrap_or_default(),
                    hubspot_url: super::detect::hubspot_url(object, id, portal_id),
                    note: String::new(),
                });
            }
        }
    }
    out.items.truncate(SHOWN);
    Ok(out)
}

fn day_start_ms(d: NaiveDate) -> i64 {
    d.and_hms_opt(0, 0, 0)
        .and_then(|t| t.and_local_timezone(jst()).single())
        .map_or(0, |t| t.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 件数の行の_key_だけを読む() {
        assert_eq!(parse_key("J04:owner:101"), Some(("J04", "101", false)));
        assert_eq!(
            parse_key("J03:holding:101:before"),
            Some(("J03", "101", true))
        );
        assert_eq!(parse_key("J11:owner:none"), Some(("J11", "none", false)));
        assert_eq!(parse_key("J06d:owner:all"), Some(("J06d", "all", false)));
        assert_eq!(
            parse_key("J04h:owner:all:month:2027-01"),
            Some(("J04h", "all", false))
        );
        assert_eq!(
            parse_key("J09cold:owner:101"),
            Some(("J09cold", "101", false))
        );
        assert_eq!(parse_key("J07:900:1"), None);
        assert_eq!(parse_key("J04:owner:x y"), None);
    }

    /// 担当を名指ししても、検索の条件が HubSpot の上限 (1 まとまり 6 個) に収まる
    #[test]
    fn 件数の決まりは1件ずつにしても条件が6個まで() {
        let (rules, _) = resolve(
            &FlowConfig::default_rules(),
            &crate::flow::tests::pipelines(),
        );
        let cfg = FlowConfig::default_rules();
        let (d, y) = cfg.holiday_set();
        let cal = BusinessCalendar::new(d, y);
        let today = NaiveDate::from_ymd_opt(2027, 1, 6).unwrap();
        for id in ["J04", "J11", "J08c", "J08e", "J08d", "J09b", "J14c"] {
            let rule = rules.iter().find(|r| r.rule.id == id).unwrap();
            let one = per_deal(rule, "101").unwrap();
            assert!(one.rule.aggregate.is_none());
            let p = plan(
                &one,
                &crate::flow::tests::pipelines(),
                today,
                &cal,
                90,
                false,
            )
            .unwrap();
            for sp in &p.searches {
                for g in &sp.groups {
                    let n = sp.base.len() + g.extra.len() + 2;
                    assert!(n <= 6, "{id}: {n}");
                }
            }
        }
    }
}
