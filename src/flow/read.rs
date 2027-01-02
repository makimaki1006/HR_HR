//! HubSpot の読み取り (Search・定義・担当者)。読むだけで、書き込みは無い。
//!
//! 決まり 1 行を、時刻の窓つきの Search に直して読む ([`plan`])。
//! - Search の条件の上限 (1 回 5 まとまり・合計 18 条件) に収まるよう、ステージごとのまとまりを分ける
//! - 1 回の条件で 10,000 件までしか返らないので、件数が多ければ窓を半分に割って読む。割れなければ打ち切って
//!   `truncated` を立てる (途中までの数を全部読めたように見せない)
//! - 範囲 (`lookback_days`) より前の件数は、別の Search の `total` だけで数える ([`count_out_of_range`])

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, TimeZone};
use serde_json::{json, Value};

use super::detect::{
    jst, parse_hubspot_time, BusinessCalendar, CompanyDeal, FlowRecord, OwnerInfo,
};
use super::drafts::listing_status::{listed_on, LISTING_CREATED, LISTING_OPENED};
use super::drafts::prepublish::{after_previous, check_from, is_target};
use super::practice::exclude;
use super::rules::{
    Aggregate, Condition, DateSource, ObjectKind, ObjectProperties, PipelineDef, Pipelines,
    ResolvedRule, RuleKind, CONTRACT_END, CONTRACT_START, CURRENT_STAGE_ENTERED,
};
use crate::hubspot::{HubSpotClient, HubSpotError};

/// Search の 1 ページ
pub const PAGE: usize = 200;
/// HubSpot の Search が 1 回の条件で返す上限 (これより少し手前で窓を割る)
pub const SEARCH_CAP: u64 = 9_800;
/// 1 回の Search の条件の上限
const MAX_GROUPS: usize = 5;
const MAX_FILTERS: usize = 18;
/// 1 つのまとまりの条件の数 (日付の窓の 2 個も入る)
const MAX_FILTERS_PER_GROUP: usize = 6;
/// 決まり 1 行で読むページの上限 (超えたら打ち切り。仮)
pub const MAX_PAGES_PER_RULE: u32 = 50;
/// 窓を割る深さの上限
const MAX_SPLIT_DEPTH: u32 = 8;

/// 読み取りの回数 (ログと試験で使う)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadStats {
    pub searches: u32,
    pub other_calls: u32,
    /// `searches` のうち、範囲より前の件数を数えた分 (普段の枠とは別の枠で数える。D135)
    pub range_searches: u32,
}

impl ReadStats {
    pub fn total(&self) -> u32 {
        self.searches + self.other_calls
    }
    pub fn add(&mut self, o: ReadStats) {
        self.searches += o.searches;
        self.other_calls += o.other_calls;
        self.range_searches += o.range_searches;
    }
}

// ---------------------------------------------------------------------------
// 定義・担当者
// ---------------------------------------------------------------------------

pub(super) fn pipeline_defs(v: &Value) -> Result<Vec<PipelineDef>, HubSpotError> {
    Ok(crate::handlers::crm_metadata::parse_pipelines(v)?
        .into_iter()
        .map(|p| PipelineDef {
            id: p.id,
            label: p.label,
            stages: p.stages.into_iter().map(|s| (s.id, s.label)).collect(),
        })
        .collect())
}

async fn raw_get(client: &HubSpotClient, path: &str) -> Result<Value, HubSpotError> {
    let r = client.read_raw(false, path, &[], None).await?;
    match r.status {
        200..=299 => r
            .body
            .ok_or_else(|| HubSpotError::Decode("empty response".into())),
        401 | 403 => Err(HubSpotError::Auth { status: r.status }),
        404 => Err(HubSpotError::NotFound),
        429 => Err(HubSpotError::RateLimited),
        s => Err(HubSpotError::Upstream { status: s }),
    }
}

/// 取引と応募のパイプライン定義 (2 回)
pub async fn read_pipelines(
    client: &HubSpotClient,
    stats: &mut ReadStats,
) -> Result<Pipelines, HubSpotError> {
    stats.other_calls += 2;
    let (deals, apps) = tokio::try_join!(
        client.deal_pipelines(),
        raw_get(client, "/crm/v3/pipelines/0-421")
    )?;
    Ok(Pipelines {
        deals: pipeline_defs(&deals)?,
        applicants: pipeline_defs(&apps)?,
    })
}

/// 取引と応募にある項目の名前 (2 回)。決まりが使う項目が HubSpot にあるかを見るため
pub async fn read_properties(
    client: &HubSpotClient,
    stats: &mut ReadStats,
) -> Result<ObjectProperties, HubSpotError> {
    stats.other_calls += 2;
    let (deals, apps) = tokio::try_join!(
        raw_get(client, "/crm/v3/properties/deals"),
        raw_get(client, "/crm/v3/properties/0-421")
    )?;
    Ok(ObjectProperties {
        deals: property_names(&deals)?,
        applicants: property_names(&apps)?,
    })
}

fn property_names(v: &Value) -> Result<BTreeSet<String>, HubSpotError> {
    let results = v
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| HubSpotError::Decode("properties without results".into()))?;
    let names: BTreeSet<String> = results
        .iter()
        .map(|p| text(p, "name"))
        .filter(|n| !n.is_empty())
        .collect();
    if names.is_empty() {
        return Err(HubSpotError::Decode("properties without names".into()));
    }
    Ok(names)
}

fn text(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// 担当者の一覧 (有効な人を先に、退職者は有効な人に無い ID だけ)。100 人ごと 1 回
pub async fn read_owners(
    client: &HubSpotClient,
    stats: &mut ReadStats,
) -> Result<HashMap<String, OwnerInfo>, HubSpotError> {
    let mut out: HashMap<String, OwnerInfo> = HashMap::new();
    for archived in [false, true] {
        let mut after: Option<String> = None;
        for _ in 0..30 {
            stats.other_calls += 1;
            let page = client.owners_page(archived, after.as_deref()).await?;
            let results = page
                .get("results")
                .and_then(Value::as_array)
                .ok_or_else(|| HubSpotError::Decode("owners without results".into()))?;
            for r in results {
                let id = text(r, "id");
                let email = text(r, "email");
                if id.is_empty() || out.contains_key(&id) {
                    continue;
                }
                let name = [text(r, "lastName"), text(r, "firstName")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                let name = if name.is_empty() {
                    email.split('@').next().unwrap_or("").to_string()
                } else {
                    name
                };
                let teams = r
                    .get("teams")
                    .and_then(Value::as_array)
                    .map(|ts| {
                        ts.iter()
                            .map(|t| text(t, "name"))
                            .filter(|n| !n.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                out.insert(
                    id,
                    OwnerInfo {
                        email,
                        name,
                        teams,
                        active: !archived,
                    },
                );
            }
            after = page
                .pointer("/paging/next/after")
                .map(|a| text(&json!({ "a": a }), "a"))
                .filter(|a| !a.is_empty());
            if after.is_none() {
                break;
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 決まり → Search
// ---------------------------------------------------------------------------

/// Search のまとまり 1 つ (`extra` に時刻の窓 `time_prop` の GTE/LTE を足す)
#[derive(Debug, Clone, PartialEq)]
pub struct GroupSpec {
    pub extra: Vec<Value>,
    pub time_prop: String,
}

/// 1 回分の Search (まとまりは OR、`base` は全部のまとまりに AND で足す)
#[derive(Debug, Clone, PartialEq)]
pub struct SearchPlan {
    pub base: Vec<Value>,
    pub groups: Vec<GroupSpec>,
}

/// 決まり 1 行の読み方: Search の組と、時刻の窓 (UNIX ミリ秒、両端を含む)
#[derive(Debug, Clone, PartialEq)]
pub struct RulePlan {
    pub searches: Vec<SearchPlan>,
    pub lo_ms: i64,
    pub hi_ms: i64,
}

fn f(prop: &str, op: &str, value: impl Into<Value>) -> Value {
    json!({ "propertyName": prop, "operator": op, "value": value.into() })
}
fn f_values(prop: &str, op: &str, values: Vec<String>) -> Value {
    json!({ "propertyName": prop, "operator": op, "values": values })
}
fn f_has(prop: &str, has: bool) -> Value {
    json!({ "propertyName": prop, "operator": if has { "HAS_PROPERTY" } else { "NOT_HAS_PROPERTY" } })
}

/// 時刻の窓の条件。ふつうは「以上」と「以下」の 2 つにし、1 まとまりの条件が上限 (6 個) を超えるときだけ
/// `BETWEEN` 1 つにまとめる (J04c の担当 1 人の件数。架電禁止先の印の条件を入れるため。本物の HubSpot で確かめ済み)
pub(crate) fn time_window(prop: &str, lo: i64, hi: i64, others: usize) -> Vec<Value> {
    if others + 2 > MAX_FILTERS_PER_GROUP {
        return vec![json!({
            "propertyName": prop, "operator": "BETWEEN",
            "value": lo.to_string(), "highValue": hi.to_string(),
        })];
    }
    vec![
        f(prop, "GTE", lo.to_string()),
        f(prop, "LTE", hi.to_string()),
    ]
}

fn day_start_ms(d: NaiveDate) -> i64 {
    jst()
        .from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("0 時"))
        .single()
        .map(|t| t.timestamp_millis())
        .unwrap_or(0)
}
fn day_end_ms(d: NaiveDate) -> i64 {
    day_start_ms(d + Duration::days(1)) - 1
}

/// `date_offset` のずれを暦日の幅にする (営業日は休みの分だけ広げる。判定はあとで正確に行う)
fn offset_span(days: i32, business: bool) -> (i64, i64) {
    let d = days as i64;
    if !business {
        return (d, d);
    }
    let wide = d.abs() * 7 / 5 + 10;
    if d >= 0 {
        (d, wide)
    } else {
        (-wide, d)
    }
}

/// まとまりを、1 回の Search の上限に収まるように分ける
fn chunk(base: Vec<Value>, groups: Vec<GroupSpec>) -> Vec<SearchPlan> {
    let per = base.len() + 2; // 窓の GTE・LTE
    let mut out: Vec<SearchPlan> = Vec::new();
    let mut cur: Vec<GroupSpec> = Vec::new();
    let mut filters = 0;
    for g in groups {
        let n = per + g.extra.len();
        if !cur.is_empty() && (cur.len() >= MAX_GROUPS || filters + n > MAX_FILTERS) {
            out.push(SearchPlan {
                base: base.clone(),
                groups: std::mem::take(&mut cur),
            });
            filters = 0;
        }
        filters += n;
        cur.push(g);
    }
    if !cur.is_empty() {
        out.push(SearchPlan { base, groups: cur });
    }
    out
}

fn stages_of(rule: &ResolvedRule, pipelines: &Pipelines) -> Vec<String> {
    if !rule.stages.is_empty() {
        return rule.stages.iter().map(|(_, s)| s.clone()).collect();
    }
    let defs = match rule.rule.object {
        ObjectKind::Deal => &pipelines.deals,
        ObjectKind::Applicant => &pipelines.applicants,
    };
    defs.iter()
        .filter(|p| rule.rule.pipelines.contains(&p.id))
        .flat_map(|p| p.stages.iter().map(|(id, _)| id.clone()))
        .filter(|s| !rule.not_stages.iter().any(|(_, n)| n == s))
        .collect()
}

/// 決まりの「今いる所」の条件のうち、Search で書けるもの (書けないものは判定で見る)
fn base_filters(rule: &ResolvedRule) -> Vec<Value> {
    let o = rule.rule.object;
    let mut base = Vec::new();
    if !rule.rule.pipelines.is_empty() {
        base.push(f_values(
            o.pipeline_property(),
            "IN",
            rule.rule.pipelines.clone(),
        ));
    }
    if !rule.not_stages.is_empty() {
        base.push(f_values(
            o.stage_property(),
            "NOT_IN",
            rule.not_stages.iter().map(|(_, s)| s.clone()).collect(),
        ));
    }
    for c in &rule.rule.conditions {
        // HR_HR 側の記録は HubSpot では絞れない (判定で見る)
        if c.property().is_some_and(super::records::is_record_property) {
            continue;
        }
        match c {
            Condition::Empty { property } => base.push(f_has(property, false)),
            Condition::NotEmpty { property } => base.push(f_has(property, true)),
            Condition::Eq { property, value } => base.push(f(property, "EQ", value.clone())),
            Condition::In { property, values } => {
                base.push(f_values(property, "IN", values.clone()))
            }
            _ => {}
        }
    }
    base
}

/// 「決まったステージでは、項目のどれかに値がある」の条件 ([`Condition::FilledIn`]) を、ステージで分けたまとまりにする。
/// 件数はまとまりごとの合計を足すので、同じ取引が 2 つのまとまりに入らないよう、前の項目が空のものだけを次に入れる
fn split_filled(rule: &ResolvedRule, stages: Vec<String>, time_prop: &str) -> Vec<GroupSpec> {
    let stage = rule.rule.object.stage_property();
    let group = |ids: Vec<String>, more: Vec<Value>| GroupSpec {
        extra: std::iter::once(f_values(stage, "IN", ids))
            .chain(more)
            .collect(),
        time_prop: time_prop.to_string(),
    };
    let found = rule.rule.conditions.iter().find_map(|c| match c {
        Condition::FilledIn {
            stage_ids,
            properties,
        } => Some((stage_ids, properties)),
        _ => None,
    });
    let Some((ids, properties)) = found else {
        return vec![group(stages, vec![])];
    };
    let (here, rest): (Vec<String>, Vec<String>) =
        stages.into_iter().partition(|s| ids.contains(s));
    let mut out = Vec::new();
    if !rest.is_empty() {
        out.push(group(rest, vec![]));
    }
    if !here.is_empty() {
        for (i, p) in properties.iter().enumerate() {
            let before = properties[..i].iter().map(|q| f_has(q, false));
            out.push(group(
                here.clone(),
                before.chain([f_has(p, true)]).collect(),
            ));
        }
    }
    out
}

/// 「空か、決まったステージでは今日より前」の条件 ([`Condition::EmptyOrPassedIn`]) を、まとまり 2 つに分けて足す
fn split_passed(rule: &ResolvedRule, today: NaiveDate, groups: Vec<GroupSpec>) -> Vec<GroupSpec> {
    let Some((property, stage_ids)) = rule.rule.conditions.iter().find_map(|c| match c {
        Condition::EmptyOrPassedIn {
            property,
            stage_ids,
        } => Some((property, stage_ids)),
        _ => None,
    }) else {
        return groups;
    };
    (groups.into_iter())
        .flat_map(|g| {
            let (mut empty, mut passed) = (g.clone(), g);
            empty.extra.push(f_has(property, false));
            passed.extra.extend([
                f(property, "LT", day_start_ms(today).to_string()),
                f_values(rule.rule.object.stage_property(), "IN", stage_ids.clone()),
            ]);
            [empty, passed]
        })
        .collect()
}

/// 決まり 1 行の読み方。`out_of_range` なら範囲より前 (件数を数える用)
pub fn plan(
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    out_of_range: bool,
) -> Option<RulePlan> {
    // HR_HR の中の計算から受け取る決まりは、HubSpot を読まない
    if rule.rule.source.is_some() {
        return None;
    }
    // 範囲より前の件数は判定を通さずに数えるので、ステージを通らずに置かれた契約 (D239) の分は数えない
    // (MTG が済んだ契約まで数えてしまう)
    let mut narrowed: ResolvedRule;
    let mut rule = rule;
    if let Some(s) = rule.rule.skipped.as_ref().filter(|_| out_of_range) {
        narrowed = rule.clone();
        (narrowed.stages).retain(|(_, id)| !s.stage_ids.contains(id));
        rule = &narrowed;
    }
    let o = rule.rule.object;
    let cutoff = rule.cutoff(today, default_lookback);
    let base = base_filters(rule);
    let stage_in = |base: &mut Vec<Value>| {
        if !rule.stages.is_empty() {
            base.push(f_values(
                o.stage_property(),
                "IN",
                rule.stages.iter().map(|(_, s)| s.clone()).collect(),
            ));
        }
    };
    // 始まりの窓 (始まりの日で) → 元の項目の窓 (暦日のずれを引く)
    let (start_lo, start_hi) = if out_of_range {
        (
            NaiveDate::from_ymd_opt(2000, 1, 1)?,
            cutoff - Duration::days(1),
        )
    } else {
        let hi = match rule.rule.show_after_business_days {
            0 => today,
            n => cal.sub(today, n),
        };
        // 「前から残っている分」は、元の決まりの範囲より前だけ
        let hi = match rule.old_before(today, default_lookback) {
            Some(b) => hi.min(b - Duration::days(1)),
            None => hi,
        };
        (cutoff, hi)
    };
    let (span_lo, span_hi) = match (rule.rule.kind, rule.rule.offset) {
        (RuleKind::DateOffset, Some(off)) => offset_span(off.days, off.business),
        _ => (0, 0),
    };
    // 期限の n 営業日前から出す決まりは、その分だけ先の日付まで読む
    let (lead_lo, lead_hi) = (rule.rule.lead_business_days).map_or((0, 0), |n| {
        offset_span(-i32::try_from(n).unwrap_or(0), true)
    });
    let (span_lo, span_hi) = (span_lo + lead_lo, span_hi + lead_hi);
    let lo = start_lo - Duration::days(span_hi);
    let hi = start_hi - Duration::days(span_lo);
    if lo > hi {
        return None;
    }
    let (mut lo_ms, mut hi_ms) = (day_start_ms(lo), day_end_ms(hi));
    let mut source = rule.rule.date_source()?;
    let mut fallback = rule.rule.start_fallback_property.as_ref();
    // 元の日が HR_HR 側の記録・次の予定: 日付では絞れないので、今そのステージにいる取引を全部読み、判定で日を見る
    if rule.reads_whole_stage() {
        if out_of_range {
            return None;
        }
        source = DateSource::CurrentStageEntered;
        fallback = None;
        lo_ms = day_start_ms(NaiveDate::from_ymd_opt(2000, 1, 1)?);
        hi_ms = day_end_ms(today);
    }
    // 今のステージに入った日: 今いる所 (ステージ IN) と、今のステージに入った日の項目の窓のまとまり 1 つ。
    // ステージごとの `hs_v2_date_entered_<ステージ>` は無いステージがあり、検索ごと断られるので使わない
    let stage_groups = || {
        let stages = stages_of(rule, pipelines);
        if stages.is_empty() {
            return Vec::new();
        }
        split_passed(
            rule,
            today,
            split_filled(rule, stages, CURRENT_STAGE_ENTERED),
        )
    };
    let searches = match (&source, fallback) {
        // ステージに入った時刻 (無ければ項目): ステージごとのまとまりに、項目の窓のまとまりを OR で足す。
        // 項目 (作成日など) だけで窓を切ると、前に作られて最近ステージに入った記録を読み落とす
        (DateSource::CurrentStageEntered, Some(fb)) => {
            let mut groups = stage_groups();
            if groups.is_empty() {
                return None;
            }
            let mut extra = Vec::new();
            stage_in(&mut extra);
            groups.push(GroupSpec {
                extra,
                time_prop: fb.clone(),
            });
            chunk(base, groups)
        }
        // 始まりが項目なら、その項目で窓を切る (無いときの項目があれば、その窓のまとまりも OR で足す)
        (DateSource::Property { property }, fb) => {
            let mut b = base;
            stage_in(&mut b);
            let mut groups = vec![GroupSpec {
                extra: vec![],
                time_prop: property.clone(),
            }];
            if let Some(fb) = fb.filter(|fb| *fb != property) {
                groups.push(GroupSpec {
                    extra: vec![],
                    time_prop: fb.clone(),
                });
            }
            chunk(b, groups)
        }
        // 項目ごとの窓のまとまりを OR で (どれが一番新しいかは判定で見る)
        (DateSource::LatestOf { properties }, _) => {
            let mut b = base;
            stage_in(&mut b);
            let groups = (properties.iter())
                .map(|p| GroupSpec {
                    extra: vec![],
                    time_prop: p.clone(),
                })
                .collect();
            chunk(b, groups)
        }
        // 上で、今のステージに入った日に直してある
        (DateSource::NextAction { .. } | DateSource::LastMtg { .. }, _) => return None,
        // ステージに入った時刻: ステージごとのまとまり
        (DateSource::CurrentStageEntered, None) => {
            let groups = stage_groups();
            if groups.is_empty() {
                return None;
            }
            chunk(base, groups)
        }
    };
    Some(RulePlan {
        searches,
        lo_ms,
        hi_ms,
    })
}

fn body(
    sp: &SearchPlan,
    lo: i64,
    hi: i64,
    props: &[String],
    limit: usize,
    after: Option<&str>,
) -> Value {
    let groups = sp.groups.iter().map(|g| group_filters(sp, g, lo, hi));
    body_of(groups.collect(), props, limit, after)
}

fn group_filters(sp: &SearchPlan, g: &GroupSpec, lo: i64, hi: i64) -> Value {
    let mut filters = sp.base.clone();
    filters.extend(g.extra.iter().cloned());
    let n = filters.len();
    filters.extend(time_window(&g.time_prop, lo, hi, n));
    json!({ "filters": filters })
}

/// 件数だけを出す行 (と、開いた一覧) の検索のまとまり。古い分を数えない線 ([`super::rules::StaleSpec`]) があれば、
/// 最後の動きが線より前のものを外す: 「項目 (`keep_if_recent` も) のどれかが線の日以降」か「`properties` がどれも空で、始まりが線の日以降」。
/// まとまりは 1 回の検索の中の OR なので、2 つに当てはまる取引も 1 件と数えられる。空なら 1 件も当てはまらない
pub(super) fn counted_groups(
    rule: &ResolvedRule,
    today: NaiveDate,
    sp: &SearchPlan,
    g: &GroupSpec,
    lo: i64,
    hi: i64,
) -> Vec<Value> {
    let Some(s) = &rule.rule.stale else {
        return vec![group_filters(sp, g, lo, hi)];
    };
    let line = day_start_ms(s.line(today));
    let arm = |more: Vec<Value>, lo: i64| {
        if lo > hi {
            return None;
        }
        let all = sp.base.iter().chain(&g.extra).cloned().chain(more);
        let mut filters = tidy(all.collect())?;
        // まとまりが多いので、窓はいつも 1 つの条件にする (1 回の検索は全部で 18 個まで)
        filters.extend(time_window(&g.time_prop, lo, hi, MAX_FILTERS_PER_GROUP));
        Some(json!({ "filters": filters }))
    };
    let moved = (s.properties.iter().chain(&s.keep_if_recent))
        .map(|p| arm(vec![f(p, "GTE", line.to_string())], lo));
    let blank = s.properties.iter().map(|p| f_has(p, false)).collect();
    (moved.chain([arm(blank, lo.max(line))]))
        .flatten()
        .collect()
}

/// 1 まとまりの条件の重なりを除く (HubSpot は 1 まとまり 6 個まで)。両立しない条件があれば None
fn tidy(filters: Vec<Value>) -> Option<Vec<Value>> {
    let mut out: Vec<Value> = Vec::new();
    for x in filters {
        let (name, op) = (x["propertyName"].clone(), x["operator"].clone());
        if out.contains(&x) {
            continue;
        }
        let same = (out.iter_mut())
            .find(|y| op == "IN" && y["propertyName"] == name && y["operator"] == "IN");
        match same {
            // 同じ項目の「どれか」は、両方に入っている値だけにする
            Some(y) => {
                let both: Vec<Value> = (y["values"].as_array().into_iter().flatten())
                    .filter(|v| x["values"].as_array().is_some_and(|w| w.contains(v)))
                    .cloned()
                    .collect();
                if both.is_empty() {
                    return None;
                }
                y["values"] = Value::Array(both);
            }
            None => out.push(x),
        }
    }
    let is = |x: &Value, name: &Value, op: &str| x["propertyName"] == *name && x["operator"] == op;
    let needs_value =
        |x: &Value| x["operator"] != "NOT_HAS_PROPERTY" && x["operator"] != "HAS_PROPERTY";
    let blank_and_set = (out.iter()).any(|x| {
        x["operator"] != "NOT_HAS_PROPERTY"
            && (out.iter()).any(|y| is(y, &x["propertyName"], "NOT_HAS_PROPERTY"))
    });
    if blank_and_set {
        return None;
    }
    // 日付で絞っている項目に「空でない」は要らない
    let valued: Vec<Value> = (out.iter().filter(|x| needs_value(x)))
        .map(|x| x["propertyName"].clone())
        .collect();
    out.retain(|x| x["operator"] != "HAS_PROPERTY" || !valued.contains(&x["propertyName"]));
    Some(out)
}

fn body_of(groups: Vec<Value>, props: &[String], limit: usize, after: Option<&str>) -> Value {
    let mut b = json!({
        "filterGroups": groups,
        "properties": props,
        "sorts": [{ "propertyName": "hs_object_id", "direction": "ASCENDING" }],
        "limit": limit,
    });
    if let Some(a) = after {
        b["after"] = json!(a);
    }
    b
}

/// 担当 1 人の件数を数える検索 (まとまりごとに 1 回)
fn for_owner(sp: &SearchPlan, g: &GroupSpec, owner_property: &str, owner_id: &str) -> SearchPlan {
    let mut base = sp.base.clone();
    // 担当を名指しするので「担当が空でない」は要らない (HubSpot の条件は 1 まとまり 6 個まで)
    base.retain(|x| x["propertyName"] != owner_property || x["operator"] != "HAS_PROPERTY");
    base.push(f(owner_property, "EQ", owner_id));
    SearchPlan {
        base,
        groups: vec![g.clone()],
    }
}

/// HubSpot の検索の上限を超える決まり (検索ごと断られて読めない)。周回と同じ組み立てを通して、送る形で数える
pub fn search_limit_problems(
    rules: &[ResolvedRule],
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
) -> Vec<String> {
    rules
        .iter()
        .filter_map(|rule| {
            let mut searches = Vec::new();
            for out_of_range in [false, true] {
                let p = plan(rule, pipelines, today, cal, default_lookback, out_of_range);
                searches.extend(p.into_iter().flat_map(|p| p.searches));
            }
            if rule.rule.aggregate == Some(Aggregate::Owner) {
                let owner = rule.rule.aggregate_owner_property()?;
                searches = searches
                    .iter()
                    .flat_map(|sp| sp.groups.iter().map(move |g| for_owner(sp, g, owner, "0")))
                    .collect();
            }
            let counted = rule.rule.stale.is_some()
                && rule.rule.aggregate == Some(Aggregate::CountTotal);
            let bodies = searches.iter().flat_map(|sp| {
                let mut v = vec![body(sp, 0, i64::MAX, &[], 1, None)];
                let lines = sp.groups.iter().filter(|_| counted);
                v.extend(lines.map(|g| {
                    body_of(counted_groups(rule, today, sp, g, 0, i64::MAX), &[], 1, None)
                }));
                v
            });
            // (まとまりの数, 1 まとまりの条件の数, 全部の条件の数) の一番大きい値
            let (groups, per_group, all) = bodies
                .map(|b| {
                    let n: Vec<usize> = b["filterGroups"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|g| g["filters"].as_array().map_or(0, Vec::len))
                        .collect();
                    (
                        n.len(),
                        n.iter().copied().max().unwrap_or(0),
                        n.iter().sum::<usize>(),
                    )
                })
                .fold((0, 0, 0), |a, b: (usize, usize, usize)| {
                    (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2))
                });
            let mut over = Vec::new();
            if per_group > MAX_FILTERS_PER_GROUP {
                over.push(format!(
                    "1 まとまりの条件が {per_group} 個（上限 {MAX_FILTERS_PER_GROUP} 個。パイプライン・ステージ・日付の範囲・担当の分も入ります）"
                ));
            }
            if groups > MAX_GROUPS {
                over.push(format!("まとまりが {groups} つ（上限 {MAX_GROUPS} つ）"));
            }
            if all > MAX_FILTERS {
                over.push(format!("条件が全部で {all} 個（上限 {MAX_FILTERS} 個）"));
            }
            (!over.is_empty()).then(|| {
                format!(
                    "「{}」: HubSpot の検索の上限を超えます。{}。条件を減らしてください",
                    rule.rule.label,
                    over.join("、")
                )
            })
        })
        .collect()
}

fn total_of(v: &Value) -> u64 {
    v.get("total").and_then(Value::as_u64).unwrap_or(0)
}

fn record_of(rule: &ResolvedRule, r: &Value) -> Option<FlowRecord> {
    let id = text(r, "id");
    if id.is_empty() {
        return None;
    }
    let o = rule.rule.object;
    let props: BTreeMap<String, String> = r
        .get("properties")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| match v {
                    Value::String(s) => Some((k.clone(), s.clone())),
                    Value::Number(n) => Some((k.clone(), n.to_string())),
                    Value::Bool(b) => Some((k.clone(), b.to_string())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let get = |k: &str| props.get(k).cloned().unwrap_or_default();
    Some(FlowRecord {
        id,
        title: o.title_property().map(get).unwrap_or_default(),
        pipeline: get(o.pipeline_property()),
        stage: get(o.stage_property()),
        props,
        newer_company_deal: None,
        company_deals: None,
        weight: None,
        key_suffix: String::new(),
    })
}

/// 決まり 1 行で読んだ記録
#[derive(Debug, Clone, Default)]
pub struct RuleRead {
    pub records: Vec<FlowRecord>,
    /// 上限で打ち切った (途中までしか読めていない)
    pub truncated: bool,
    /// 読めたが確かめられなかったこと (人に見せる文)
    pub problems: Vec<String>,
}

/// 1 回分の Search を窓ごとに読む (多すぎれば窓を割る)
#[allow(clippy::too_many_arguments)]
async fn read_search(
    client: &HubSpotClient,
    object: &str,
    sp: &SearchPlan,
    lo: i64,
    hi: i64,
    props: &[String],
    stats: &mut ReadStats,
    pages_left: &mut u32,
    out: &mut Vec<Value>,
) -> Result<bool, HubSpotError> {
    // (lo, hi, 深さ) の積み上げ。古い窓から読む
    let mut stack = vec![(lo, hi, 0u32)];
    let mut truncated = false;
    while let Some((lo, hi, depth)) = stack.pop() {
        if *pages_left == 0 {
            return Ok(true);
        }
        *pages_left -= 1;
        stats.searches += 1;
        let first = search_page(client, object, sp, lo, hi, props, PAGE, None).await?;
        let total = total_of(&first);
        if total > SEARCH_CAP {
            if depth < MAX_SPLIT_DEPTH && hi - lo > 60_000 {
                let mid = lo + (hi - lo) / 2;
                stack.push((mid + 1, hi, depth + 1));
                stack.push((lo, mid, depth + 1));
                continue;
            }
            truncated = true;
        }
        let mut page = first;
        loop {
            if let Some(rs) = page.get("results").and_then(Value::as_array) {
                out.extend(rs.iter().cloned());
            }
            let after = page
                .pointer("/paging/next/after")
                .map(|a| text(&json!({ "a": a }), "a"))
                .filter(|a| !a.is_empty());
            let Some(after) = after else { break };
            if *pages_left == 0 {
                truncated = true;
                break;
            }
            *pages_left -= 1;
            stats.searches += 1;
            page = search_page(client, object, sp, lo, hi, props, PAGE, Some(&after)).await?;
        }
    }
    Ok(truncated)
}

#[allow(clippy::too_many_arguments)]
async fn search_page(
    client: &HubSpotClient,
    object: &str,
    sp: &SearchPlan,
    lo: i64,
    hi: i64,
    props: &[String],
    limit: usize,
    after: Option<&str>,
) -> Result<Value, HubSpotError> {
    client
        .search(object, body(sp, lo, hi, props, limit, after))
        .await
}

/// 取引ごとの、最後に成約か納品管理へ入った日時 (無ければ None)。返らなかった取引は入れない。
/// ステージとパイプラインの変更の履歴つきのまとめ読み 1 回 (50 件ごと)
pub async fn contract_closed_at(
    client: &HubSpotClient,
    ids: &[String],
    stats: &mut ReadStats,
) -> Result<HashMap<String, Option<DateTime<FixedOffset>>>, HubSpotError> {
    let props = ["dealstage", "pipeline"];
    stats.other_calls += ids.len().div_ceil(50) as u32;
    let rows = client
        .batch_read_with_history("deals", ids, &props, &props)
        .await?;
    let last = |row: &Value, prop: &str, value: &str| {
        let list = row.pointer(&format!("/propertiesWithHistory/{prop}"))?;
        (list.as_array()?.iter())
            .filter(|h| h["value"].as_str() == Some(value))
            .filter_map(|h| parse_hubspot_time(h["timestamp"].as_str()?))
            .max()
    };
    Ok(rows
        .iter()
        .map(|r| {
            let closed = last(r, "dealstage", CLOSED_WON).max(last(r, "pipeline", DELIVERY));
            (text(r, "id"), closed)
        })
        .collect())
}

/// リクロジ受注管理_商談の「成約」
const CLOSED_WON: &str = "52017683";
/// リクロジ_納品管理
const DELIVERY: &str = "21596025";

/// 1 周の中で、同じ形の検索をする決まりどうしの読み取りを 1 回にまとめる入れ物。
/// 同じ検索 (J17b と J18) のほか、いるステージだけが違う検索 (J08c・J08d) も、ステージを合わせて 1 回で読み、
/// 決まりごとに自分のステージの分だけを使う。変更の履歴も 1 回だけ読む。周回ごとに作り、終わったら捨てる
#[derive(Default)]
pub struct SharedReads {
    /// 検索の形 (ステージを除く) → 2 つ以上の決まりが使う検索
    reads: HashMap<String, SharedRead>,
    /// (項目, 取引ID) → 今の値が入った日時
    set_at: HashMap<(String, String), Option<String>>,
}

struct SharedRead {
    /// ステージを合わせた検索
    plan: RulePlan,
    /// この検索を使う決まりの数と、その項目の全部
    users: u32,
    props: BTreeSet<String>,
    /// 読めた記録
    raw: Option<Vec<Value>>,
}

/// ステージの IN だけが違う検索なら、そのステージの一覧 (まとまり 1 つの検索)
fn stage_values<'a>(rule: &ResolvedRule, p: &'a mut RulePlan) -> Option<&'a mut Vec<Value>> {
    let [sp] = p.searches.as_mut_slice() else {
        return None;
    };
    let [g] = sp.groups.as_mut_slice() else {
        return None;
    };
    // 今のステージに入った日で見る決まりはまとまりの中に、日の項目で見る決まりは全部に掛ける側に、ステージがある
    let f = match (g.extra.as_mut_slice(), sp.base.as_mut_slice()) {
        ([f], _) | ([], [f]) => f,
        _ => return None,
    };
    (!rule.stages.is_empty() && f["propertyName"] == rule.rule.object.stage_property())
        .then(|| f["values"].as_array_mut())?
}

impl SharedReads {
    /// `rules` は、この周回で読む決まりだけ
    pub fn new<'a>(
        rules: impl IntoIterator<Item = &'a ResolvedRule>,
        pipelines: &Pipelines,
        today: NaiveDate,
        cal: &BusinessCalendar,
        default_lookback: u32,
    ) -> Self {
        let mut out: HashMap<String, SharedRead> = HashMap::new();
        for rule in rules {
            let Some(mut p) = plan(rule, pipelines, today, cal, default_lookback, false) else {
                continue;
            };
            let u = out
                .entry(Self::key(rule, &p))
                .or_insert_with(|| SharedRead {
                    plan: p.clone(),
                    users: 0,
                    props: BTreeSet::new(),
                    raw: None,
                });
            u.users += 1;
            u.props.extend(rule.properties());
            if let (Some(own), Some(all)) =
                (stage_values(rule, &mut p), stage_values(rule, &mut u.plan))
            {
                for v in own.drain(..) {
                    if !all.contains(&v) {
                        all.push(v);
                    }
                }
            }
        }
        out.retain(|_, u| u.users > 1);
        Self {
            reads: out,
            ..Default::default()
        }
    }

    fn key(rule: &ResolvedRule, p: &RulePlan) -> String {
        let mut p = p.clone();
        if let Some(v) = stage_values(rule, &mut p) {
            v.clear();
        }
        format!("{} {p:?}", rule.rule.object.api_name())
    }
}

/// 検索の組を全部読む (記録, 途中で打ち切ったか)。検索は `pages_left` 回まで
async fn read_plan(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    p: &RulePlan,
    props: &[String],
    mut pages_left: u32,
    stats: &mut ReadStats,
) -> Result<(Vec<Value>, bool), HubSpotError> {
    let object = rule.rule.object.api_name();
    let mut raw = Vec::new();
    let mut truncated = false;
    for sp in &p.searches {
        truncated |= read_search(
            client,
            object,
            sp,
            p.lo_ms,
            p.hi_ms,
            props,
            stats,
            &mut pages_left,
            &mut raw,
        )
        .await?;
    }
    Ok((raw, truncated))
}

/// 件数の多い決まりの記録を、`pages` 回の検索までまとめて読む (ほかの条件の確かめはしない)
#[allow(clippy::too_many_arguments)]
pub(super) async fn read_many(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    pages: u32,
    stats: &mut ReadStats,
) -> Result<(Vec<FlowRecord>, bool), HubSpotError> {
    let Some(p) = plan(rule, pipelines, today, cal, default_lookback, false) else {
        return Ok((Vec::new(), false));
    };
    let (raw, truncated) = read_plan(client, rule, &p, &rule.properties(), pages, stats).await?;
    let mut seen = BTreeSet::new();
    let records = (raw.iter().filter_map(|r| record_of(rule, r)))
        .filter(|r| seen.insert(r.id.clone()))
        .collect();
    Ok((records, truncated))
}

/// 決まり 1 行の記録を読む
#[allow(clippy::too_many_arguments)]
pub async fn read_rule(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    stats: &mut ReadStats,
) -> Result<RuleRead, HubSpotError> {
    let mut one = SharedReads::default();
    read_rule_shared(
        client,
        rule,
        pipelines,
        today,
        cal,
        default_lookback,
        &mut one,
        stats,
    )
    .await
}

/// [`read_rule`] と同じ。同じ条件の検索は `shared` の結果を使う
#[allow(clippy::too_many_arguments)]
pub async fn read_rule_shared(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    shared: &mut SharedReads,
    stats: &mut ReadStats,
) -> Result<RuleRead, HubSpotError> {
    let mut out = RuleRead::default();
    if rule.rule.kind == RuleKind::Calendar {
        return Ok(out);
    }
    let Some(p) = plan(rule, pipelines, today, cal, default_lookback, false) else {
        return Ok(out);
    };
    let key = SharedReads::key(rule, &p);
    // まとめた検索が失敗した・多すぎて打ち切ったら、その周回は決まりごとに読む
    // (1 つのステージの読めなさを、ほかの決まりに広げない)
    if let Some(s) = shared.reads.get_mut(&key).filter(|s| s.raw.is_none()) {
        let props: Vec<String> = s.props.iter().cloned().collect();
        match read_plan(client, rule, &s.plan, &props, MAX_PAGES_PER_RULE, stats).await {
            Ok((raw, false)) => s.raw = Some(raw),
            Ok((_, true)) | Err(_) => {
                shared.reads.remove(&key);
            }
        }
    }
    let merged = shared.reads.get(&key).and_then(|s| s.raw.as_ref());
    let own;
    let raw = match merged {
        Some(raw) => raw,
        None => {
            let (raw, truncated) = read_plan(
                client,
                rule,
                &p,
                &rule.properties(),
                MAX_PAGES_PER_RULE,
                stats,
            )
            .await?;
            out.truncated = truncated;
            own = raw;
            &own
        }
    };
    let mut seen = BTreeSet::new();
    out.records = raw
        .iter()
        .filter_map(|r| record_of(rule, r))
        // まとめて読んだときは、ほかの決まりのステージの分も入っている
        .filter(|r| {
            merged.is_none()
                || rule.stages.is_empty()
                || rule.stages.contains(&(r.pipeline.clone(), r.stage.clone()))
        })
        .filter(|r| seen.insert(r.id.clone()))
        .collect();
    if rule
        .rule
        .conditions
        .iter()
        .any(|c| matches!(c, Condition::NoNewerCompanyDeal))
        && !out.records.is_empty()
    {
        // 確かめられなければ読み取りごと失敗にする (前に読めた結果を残し、次の周回でやり直す。D136)。
        // 確かめないまま出すと、新しい取引のある会社の取引まで出る
        mark_newer_company_deals(client, &mut out.records, stats).await?;
    }
    if rule
        .rule
        .conditions
        .iter()
        .any(|c| matches!(c, Condition::NoBookingDeal))
        && !out.records.is_empty()
    {
        // 確かめられなければ読み取りごと失敗にする (前に読めた結果を残し、次の周回でやり直す)。
        // 確かめないまま「計上の取引が無い」にすると、間違った行が出る
        mark_booking_deals(client, &mut out.records, stats).await?;
    }
    if let Some(p) = &rule.rule.start_when_set {
        // 読めなければ読み取りごと失敗にする (周回ごとに期限が変わって見えないように、前に読めた結果を残す)
        mark_value_set_at(client, p, &mut out.records, &mut shared.set_at, stats).await?;
    }
    if rule.rule.live_listing.is_some() && !out.records.is_empty() {
        // 読めなくても失敗にしない (印を入れず、今の形のまま出す。D133)
        if let Err(e) = mark_listing_states(client, &mut out.records, today, stats).await {
            tracing::warn!(rule = %rule.rule.id, error_kind = e.error_kind(), "flow: 求人の公開の状態を読めませんでした");
            out.problems.push(format!(
                "「{}」: 求人の公開の状態を読めなかったので、前に読めた状態で出しています（一度も読めていない取引は、公開中の求人があるかを見ずに出しています）",
                rule.rule.label
            ));
        }
    }
    if rule
        .rule
        .conditions
        .iter()
        .any(|c| matches!(c, Condition::NoteOnStartDay))
        && !out.records.is_empty()
    {
        // 読めなければ読み取りごと失敗にする (行を出さず、次の周回でやり直す)
        mark_notes_on_start_day(client, rule, &mut out.records, today, cal, stats).await?;
    }
    Ok(out)
}

/// 始まりの日が今日の取引だけ、関連するメモを読み、今日 (日本時間) 作られたメモがあるかを記録に入れる
/// ([`Condition::NoteOnStartDay`])。関連の読み取り 1 回 (500 件ごと) とメモの読み取り 1 回 (100 件ごと)。
/// 始まりの日が今日でない取引は読まない (その日にしか出ない決まりに使う)
async fn mark_notes_on_start_day(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    records: &mut [FlowRecord],
    today: NaiveDate,
    cal: &BusinessCalendar,
    stats: &mut ReadStats,
) -> Result<(), HubSpotError> {
    let ids: Vec<String> = records
        .iter()
        .filter(|r| {
            super::detect::start_with(rule, r, cal)
                .is_some_and(|s| s.with_timezone(&jst()).date_naive() == today)
        })
        .map(|r| r.id.clone())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    stats.other_calls += ids.len().div_ceil(500) as u32;
    let linked = client
        .batch_association_ids_complete("deals", "notes", &ids)
        .await?;
    let notes: Vec<String> = linked
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut made_today: std::collections::HashSet<String> = Default::default();
    if !notes.is_empty() {
        stats.other_calls += notes.len().div_ceil(100) as u32;
        for n in client
            .batch_read("notes", &notes, &["hs_createdate"])
            .await?
        {
            let day = n
                .properties
                .get("hs_createdate")
                .and_then(|v| v.as_deref())
                .and_then(parse_hubspot_time)
                .map(|t| t.with_timezone(&jst()).date_naive());
            if day == Some(today) {
                made_today.insert(n.id);
            }
        }
    }
    for r in records.iter_mut().filter(|r| ids.contains(&r.id)) {
        let has = linked
            .get(&r.id)
            .into_iter()
            .flatten()
            .any(|n| made_today.contains(n));
        r.props.insert(
            super::detect::NOTE_ON_START_DAY.into(),
            if has { "yes" } else { "no" }.into(),
        );
    }
    Ok(())
}

/// 取引の項目に今の値が入った日時を記録に入れる (`start_when_set`)。変更の履歴つきのまとめ読み 1 回 (50 件ごと)。
/// 値が空の取引は読まない。履歴が返らなかった取引には入れない (始まりのまま数える)
async fn mark_value_set_at(
    client: &HubSpotClient,
    property: &str,
    records: &mut [FlowRecord],
    read: &mut HashMap<(String, String), Option<String>>,
    stats: &mut ReadStats,
) -> Result<(), HubSpotError> {
    let key = |id: &str| (property.to_string(), id.to_string());
    let ids: Vec<String> = (records.iter())
        .filter(|r| r.prop(property).is_some() && !read.contains_key(&key(&r.id)))
        .map(|r| r.id.clone())
        .collect();
    if !ids.is_empty() {
        stats.other_calls += ids.len().div_ceil(50) as u32;
        let rows = client
            .batch_read_with_history("deals", &ids, &[property], &[property])
            .await?;
        read.extend(ids.iter().map(|id| (key(id), None)));
        for v in &rows {
            read.insert(key(&text(v, "id")), value_set_at(v, property));
        }
    }
    for r in records.iter_mut() {
        if let Some(Some(t)) = read.get(&key(&r.id)) {
            r.props
                .insert(super::detect::VALUE_SET_AT.into(), t.clone());
        }
    }
    Ok(())
}

/// 履歴 (新しい順) から、今の値が入った日時。同じ値の書き直しは、最初に入った時刻を使う
fn value_set_at(row: &Value, property: &str) -> Option<String> {
    let mut list: Vec<(chrono::DateTime<chrono::FixedOffset>, &str)> = row
        .pointer(&format!("/propertiesWithHistory/{property}"))?
        .as_array()?
        .iter()
        .filter_map(|h| {
            let at = parse_hubspot_time(h["timestamp"].as_str()?)?;
            Some((at, h["value"].as_str().unwrap_or("").trim()))
        })
        .collect();
    list.sort_by_key(|x| std::cmp::Reverse(x.0));
    let now = list.first()?.1;
    let same = list.iter().take_while(|(_, v)| *v == now);
    same.last().map(|(at, _)| at.to_rfc3339())
}

/// 取引に関連する取引に、計上のパイプラインの取引があるかを記録に入れる ([`Condition::NoBookingDeal`])。
/// 1 件でも確かめられなければ失敗を返す。
/// 関連の読み取り 1 回 (500 件ごと) と、関連の取引のパイプラインの読み取り 1 回 (100 件ごと)
async fn mark_booking_deals(
    client: &HubSpotClient,
    records: &mut [FlowRecord],
    stats: &mut ReadStats,
) -> Result<(), HubSpotError> {
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    stats.other_calls += ids.len().div_ceil(500) as u32;
    // 一部の取引だけ読めなかったときも失敗にする (読めなかった取引を「無い」にしない)
    let linked = client
        .batch_association_ids_complete("deals", "deals", &ids)
        .await?;
    let others: Vec<String> = linked
        .values()
        .flatten()
        .filter(|d| !ids.contains(d))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut booking: std::collections::HashSet<String> = Default::default();
    if !others.is_empty() {
        stats.other_calls += others.len().div_ceil(100) as u32;
        for r in client.batch_read("deals", &others, &["pipeline"]).await? {
            let pipeline = r
                .properties
                .get("pipeline")
                .and_then(|v| v.as_deref())
                .unwrap_or("");
            if super::drafts::booking_missing::is_accounting(pipeline) {
                booking.insert(r.id);
            }
        }
    }
    for r in records.iter_mut() {
        let has = linked
            .get(&r.id)
            .into_iter()
            .flatten()
            .any(|d| booking.contains(d));
        r.props.insert(
            super::detect::BOOKING_DEAL.into(),
            if has { "yes" } else { "no" }.into(),
        );
    }
    Ok(())
}

/// 範囲より前の件数 (Search の total だけ。条件のうち Search で書けないものは見ないので、目安)
#[allow(clippy::too_many_arguments)]
pub async fn count_out_of_range(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    stats: &mut ReadStats,
) -> Result<Option<u64>, HubSpotError> {
    let Some(p) = plan(rule, pipelines, today, cal, default_lookback, true) else {
        return Ok(None);
    };
    let object = rule.rule.object.api_name();
    let mut n = 0;
    for sp in &p.searches {
        stats.searches += 1;
        let v = search_page(
            client,
            object,
            sp,
            p.lo_ms,
            p.hi_ms,
            &["hs_object_id".into()],
            1,
            None,
        )
        .await?;
        n += total_of(&v);
    }
    Ok(Some(n))
}

/// 範囲より前の記録 (`count_old` の決まり。条件を見るのは判定) と、途中で打ち切ったか。
/// 検索は `budget` 回まで (件数が多いと期間を割って何度も読むので、1 周の枠の残りを渡す)
#[allow(clippy::too_many_arguments)]
pub async fn read_out_of_range(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    budget: u32,
    stats: &mut ReadStats,
) -> Result<(Vec<FlowRecord>, bool), HubSpotError> {
    let Some(p) = plan(rule, pipelines, today, cal, default_lookback, true) else {
        return Ok((vec![], false));
    };
    let budget = budget.min(MAX_PAGES_PER_RULE);
    let (raw, truncated) = read_plan(client, rule, &p, &rule.properties(), budget, stats).await?;
    let mut seen = BTreeSet::new();
    let records = raw
        .iter()
        .filter_map(|r| record_of(rule, r))
        .filter(|r| seen.insert(r.id.clone()))
        .collect();
    Ok((records, truncated))
}

/// 担当者 1 人の件数を Search の total で数える (記録は 1 件だけ読む)。
/// 返すのは、一番早い始まりの記録に件数を `weight` として載せたもの。0 件なら None
#[allow(clippy::too_many_arguments)]
pub async fn count_for_owner(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    owner_property: &str,
    owner_id: &str,
    split: Option<NaiveDate>,
    stats: &mut ReadStats,
) -> Result<Vec<FlowRecord>, HubSpotError> {
    let Some(p) = plan(rule, pipelines, today, cal, default_lookback, false) else {
        return Ok(Vec::new());
    };
    let (all, fresh, split) = count_by(client, rule, &p, split, stats, |sp, g| {
        for_owner(sp, g, owner_property, owner_id)
    })
    .await?;
    Ok(weighed(all, fresh, split))
}

/// 担当で分けない件数の決まり ([`Aggregate::CountTotal`]) を、Search の total で数える
pub async fn count_total(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    stats: &mut ReadStats,
) -> Result<Vec<FlowRecord>, HubSpotError> {
    let Some(p) = plan(rule, pipelines, today, cal, default_lookback, false) else {
        return Ok(Vec::new());
    };
    let props = rule.properties();
    let (mut all, mut kept) = (Count::default(), Count::default());
    for sp in &p.searches {
        for g in &sp.groups {
            let plain = vec![group_filters(sp, g, p.lo_ms, p.hi_ms)];
            all.add(count_once(client, rule, plain, &g.time_prop, &props, stats).await?);
            if rule.rule.stale.is_some() {
                let groups = counted_groups(rule, today, sp, g, p.lo_ms, p.hi_ms);
                if !groups.is_empty() {
                    kept.add(count_once(client, rule, groups, &g.time_prop, &props, stats).await?);
                }
            }
        }
    }
    if rule.rule.stale.is_none() {
        return Ok(weighed(all, Count::default(), None));
    }
    // 線より前の分は件数だけを添える (D273)。数える分が 0 件でも、外した件数は残す
    let left_out = all.n.saturating_sub(kept.n);
    let n = kept.n.min(u32::MAX as u64) as u32;
    let first = kept.first.or(all.first.filter(|_| left_out > 0));
    Ok(first
        .map(|(_, mut r)| {
            r.weight = Some(n);
            r.props.insert(STALE_LEFT_OUT.into(), left_out.to_string());
            r
        })
        .into_iter()
        .collect())
}

/// 古い分を数えない線 (D273) で外した件数を、件数の代表の記録に入れる印
pub const STALE_LEFT_OUT: &str = "flow_stale_left_out";

/// 1 回の検索の件数と、一番早い始まりの 1 件
async fn count_once(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    groups: Vec<Value>,
    time_prop: &str,
    props: &[String],
    stats: &mut ReadStats,
) -> Result<Count, HubSpotError> {
    let mut props = props.to_vec();
    if !props.iter().any(|p| p == time_prop) {
        props.push(time_prop.to_string());
    }
    // 練習の取引は数えない。一番早い 1 件がそれなら次を見るので、その数だけ多く読む
    let deals = rule.rule.object == ObjectKind::Deal;
    let practice = if deals { exclude::ids().len() } else { 0 };
    let mut b = body_of(groups, &props, 1 + practice, None);
    // 一番早い始まりの 1 件を返させる (期限はそこから数える)
    b["sorts"] = json!([{ "propertyName": time_prop, "direction": "ASCENDING" }]);
    stats.searches += 1;
    let out = if practice > 0 {
        stats.searches += 1;
        exclude::in_total(client, &b).await
    } else {
        0
    };
    let mut v = client.search(rule.rule.object.api_name(), b).await?;
    if practice > 0 {
        v = exclude::rows(v);
    }
    let r = (v.get("results").and_then(Value::as_array))
        .and_then(|a| a.first())
        .and_then(|r| record_of(rule, r));
    Ok(Count {
        n: total_of(&v).saturating_sub(out),
        first: r.map(|r| {
            let t = (r.props.get(time_prop))
                .and_then(|s| parse_hubspot_time(s))
                .map_or(i64::MAX, |t| t.timestamp_millis());
            (t, r)
        }),
    })
}

/// 退職した人の名前のまま・担当が空の取引 (D193) の記録に付ける印。値は [`ORPHAN_RETIRED`] か [`ORPHAN_EMPTY`]
pub const ORPHAN_KIND: &str = "flow_orphan_kind";
pub const ORPHAN_RETIRED: &str = "retired";
pub const ORPHAN_EMPTY: &str = "empty";

/// HubSpot の IN の条件に入れる値の数の上限
const IN_VALUES: usize = 100;

/// 担当ごとの件数の決まり (J04) と同じ条件で、担当が退職した人 (`retired`) か空の取引を数える (D193)。
/// 担当の「空でない」の条件を「退職した人のどれか (100 人ずつ)」と「空」に置き換えるので、条件の数は担当 1 人の数え方と同じ。
/// 返す記録は担当の項目を外し、[`ORPHAN_KIND`] の印を付ける (担当が空の 1 行にまとまる)
#[allow(clippy::too_many_arguments)]
pub async fn count_orphans(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    pipelines: &Pipelines,
    today: NaiveDate,
    cal: &BusinessCalendar,
    default_lookback: u32,
    owner_property: &str,
    retired: &[String],
    _split: Option<NaiveDate>,
    stats: &mut ReadStats,
) -> Result<Vec<FlowRecord>, HubSpotError> {
    let Some(p) = plan(rule, pipelines, today, cal, default_lookback, false) else {
        return Ok(Vec::new());
    };
    let replace = |sp: &SearchPlan, g: &GroupSpec, filter: Value, time_prop: Option<&str>| {
        let mut base = sp.base.clone();
        base.retain(|x| x["propertyName"] != owner_property || x["operator"] != "HAS_PROPERTY");
        base.push(filter);
        let mut g = g.clone();
        if let Some(t) = time_prop {
            g.time_prop = t.to_string();
        }
        SearchPlan {
            base,
            groups: vec![g],
        }
    };
    let mut out = Vec::new();
    // 担当が空の取引は、担当が付いたことが無いことがあるので、始まりを作成日にする (条件の数は変わらない)。
    // 判定は始まりの項目を読むので、作成日の値を始まりの項目に写す
    // 差し替えるのは、始まりが担当の付いた日の決まり (J04) だけ。J04c は再架電日のまま数える
    let by_created = rule.rule.starts_at_owner_assigned();
    let created = rule.rule.object.created_property();
    let start = rule.rule.start_property.clone().filter(|_| by_created);
    let mark = |records: Vec<FlowRecord>, kind: &str| -> Vec<FlowRecord> {
        records
            .into_iter()
            .map(|mut r| {
                r.props.remove(owner_property);
                r.props.insert(ORPHAN_KIND.into(), kind.to_string());
                if kind == ORPHAN_EMPTY {
                    if let (Some(start), Some(c)) = (&start, r.props.get(created).cloned()) {
                        r.props.insert(start.clone(), c);
                    }
                }
                r
            })
            .collect()
    };
    // 退職・空の行は「前から残っているもの」に分けないので、境目で分けて数えない
    let split = None;
    // 退職した人の分も、担当が空の分も、始まりの下限を外す (古いリストを配ったまま辞めた人の分も数える)
    let mut whole = p.clone();
    whole.lo_ms = NaiveDate::from_ymd_opt(2000, 1, 1).map_or(0, day_start_ms);
    // 退職した人の分 (100 人ずつまとめて数え、足す)。見る範囲より前に始まった分を別の重みにしておき、
    // 「範囲より前から止まっている取引」の件数から引く (同じ取引を二重に数えない)。行は 1 つにまとまる
    let old_split = Some(rule.cutoff(today, default_lookback));
    let mut sum = (Count::default(), Count::default(), None);
    for chunk in retired.chunks(IN_VALUES) {
        let (all, fresh, sp) = count_by(client, rule, &whole, old_split, stats, |s, g| {
            replace(s, g, f_values(owner_property, "IN", chunk.to_vec()), None)
        })
        .await?;
        sum.0.add(all);
        sum.1.add(fresh);
        sum.2 = sp;
    }
    out.extend(mark(weighed(sum.0, sum.1, sum.2), ORPHAN_RETIRED));
    // 担当が空の取引は、担当が付いたことが無いことがあるので作成日から
    let (all, fresh, sp) = count_by(client, rule, &whole, split, stats, |s, g| {
        replace(
            s,
            g,
            f_has(owner_property, false),
            by_created.then_some(created),
        )
    })
    .await?;
    out.extend(mark(weighed(all, fresh, sp), ORPHAN_EMPTY));
    Ok(out)
}

/// 決まりの Search を `one` で組み直して total を数える。戻り値は (全部, 境目より後に始まった分, 境目があったか)。
/// 境目 (期限が動かし始める日以降になる最初の始まりの日。[`super::detect::carry_split_day`]) が窓の中にあれば、
/// それより後に始まった分を別に数える (前から残っている分と分けるため)
async fn count_by(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    p: &RulePlan,
    split: Option<NaiveDate>,
    stats: &mut ReadStats,
    one: impl Fn(&SearchPlan, &GroupSpec) -> SearchPlan,
) -> Result<(Count, Count, Option<i64>), HubSpotError> {
    let props = rule.properties();
    let split_ms = split
        .map(day_start_ms)
        .filter(|g| *g > p.lo_ms && *g <= p.hi_ms);
    let mut all = Count::default();
    let mut fresh = Count::default();
    for sp in &p.searches {
        for g in &sp.groups {
            let shaped = one(sp, g);
            // 組み直しで時刻の項目を変えたら (担当が空の取引の作成日)、その項目で並べて読む
            let g = shaped.groups.first().unwrap_or(g);
            let mut none = false;
            for (lo, into) in [(Some(p.lo_ms), &mut all), (split_ms, &mut fresh)] {
                let Some(lo) = lo else { continue };
                // 全部が 0 件なら、境目より後も 0 件
                if none {
                    continue;
                }
                let groups = vec![group_filters(&shaped, g, lo, p.hi_ms)];
                let c = count_once(client, rule, groups, &g.time_prop, &props, stats).await?;
                none = c.n == 0;
                into.add(c);
            }
        }
    }
    Ok((all, fresh, split_ms))
}

/// 数えた件数を、代表の記録 (一番早い 1 件) の重みにする。境目があれば、前から残っている分と新しく始まった分の 2 件
fn weighed(all: Count, fresh: Count, split: Option<i64>) -> Vec<FlowRecord> {
    let weigh = |c: Count, n: u64| {
        c.first.filter(|_| n > 0).map(|(_, mut r)| {
            r.weight = Some(n.min(u32::MAX as u64) as u32);
            r
        })
    };
    if split.is_none() {
        let n = all.n;
        return weigh(all, n).into_iter().collect();
    }
    // 一番早い 1 件 (前から残っている分の代表) と、新しく始まった分の一番早い 1 件
    let older = all.n.saturating_sub(fresh.n);
    let fresh_n = fresh.n;
    weigh(all, older)
        .into_iter()
        .chain(weigh(fresh, fresh_n))
        .collect()
}

#[derive(Default)]
struct Count {
    n: u64,
    first: Option<(i64, FlowRecord)>,
}

impl Count {
    /// 件数を足し、一番早い 1 件を残す
    fn add(&mut self, o: Count) {
        self.n += o.n;
        if let Some((t, r)) = o.first {
            if self.first.as_ref().is_none_or(|(ft, _)| t < *ft) {
                self.first = Some((t, r));
            }
        }
    }
}

/// 求人 (0-420) の `kyuujin_status` の値
const LISTING_PUBLISHED: &str = "公開中";

/// HubSpot の日時を日本時間の日にする (読めなければ無し)
fn jst_day(v: &str) -> Option<NaiveDate> {
    parse_hubspot_time(v).map(|t| t.with_timezone(&jst()).date_naive())
}

/// 取引に結び付いた求人 (0-420) のうち、公開中のものと、これから公開するもの (公開中でも公開終了でもない) があるか。
/// 状態を読めなかった求人は「これから公開する」に数える (出さない側に倒さない)
async fn mark_listing_states(
    client: &HubSpotClient,
    records: &mut [FlowRecord],
    today: NaiveDate,
    stats: &mut ReadStats,
) -> Result<(), HubSpotError> {
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    stats.other_calls += ids.len().div_ceil(500) as u32;
    let linked = client
        .batch_association_ids_complete("deals", "0-420", &ids)
        .await?;
    let listings: Vec<String> = linked
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let status = listing_states(client, &listings, stats).await?;
    let deals: Vec<DealDays> = (records.iter())
        .map(|r| {
            let mine = linked.get(&r.id).into_iter().flatten();
            let live = (mine.filter_map(|l| status.get(l))).filter(|s| s.0 == LISTING_PUBLISHED);
            let days = live.filter_map(|s| s.1).collect();
            (r.id.clone(), contract_start(r), days)
        })
        .collect();
    let froms = check_froms(client, &deals, today, stats).await?;
    for r in records.iter_mut() {
        let mine = || linked.get(&r.id).into_iter().flatten();
        let live = mine().any(|l| status.get(l).is_some_and(|s| s.0 == LISTING_PUBLISHED));
        let from = froms[&r.id].0;
        // 返らなかった求人は、今までどおり確かめる求人に数える (無いことにしない)
        let check: Vec<&str> = mine()
            .filter(|l| status.get(*l).is_none_or(|(s, at)| is_target(s, *at, from)))
            .map(String::as_str)
            .collect();
        let (pending, check) = (!check.is_empty(), check.join(","));
        let yn = |b: bool| if b { "yes" } else { "no" }.to_string();
        r.props.insert(super::detect::LIVE_LISTING.into(), yn(live));
        r.props
            .insert(super::detect::PENDING_LISTING.into(), yn(pending));
        r.props.insert(super::detect::CHECK_LISTINGS.into(), check);
        r.props
            .insert(super::detect::CHECK_FROM.into(), from.to_string());
    }
    Ok(())
}

/// 求人の公開の状態と、いつからの求人か ([`listed_on`])
async fn listing_states(
    client: &HubSpotClient,
    ids: &[String],
    stats: &mut ReadStats,
) -> Result<HashMap<String, (String, Option<NaiveDate>)>, HubSpotError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    stats.other_calls += ids.len().div_ceil(100) as u32;
    let rows = client.batch_read(
        "0-420",
        ids,
        &["kyuujin_status", LISTING_CREATED, LISTING_OPENED],
    );
    Ok((rows.await?.into_iter())
        .map(|r| {
            let get = |k: &str| r.properties.get(k).cloned().flatten().unwrap_or_default();
            let v = (
                get("kyuujin_status").trim().to_string(),
                listed_on(&get(LISTING_OPENED), &get(LISTING_CREATED)),
            );
            (r.id, v)
        })
        .collect())
}

/// 取引・契約の始まり・付いている公開中の求人の始まりの日
pub(crate) type DealDays = (String, Option<NaiveDate>, Vec<NaiveDate>);

/// 取引ごとの、もう公開中の求人を確かめる始まりの日の下限と、前の契約を確かめられたか (D322)。
///
/// 前の契約は、同じ会社の納品管理の取引のうち、先に始まったもの。契約の始まりより前に公開した求人が
/// ある取引だけ読む (ほかの取引では、前の契約があってもなくても対象が変わらない)
pub(crate) async fn check_froms(
    client: &HubSpotClient,
    deals: &[DealDays],
    today: NaiveDate,
    stats: &mut ReadStats,
) -> Result<HashMap<String, (NaiveDate, bool)>, HubSpotError> {
    let need = |(id, start, days): &DealDays| {
        let (start, from) = ((*start)?, check_from(*start, today));
        (days.iter().any(|d| *d >= from && *d < start)).then(|| id.clone())
    };
    let ids: Vec<String> = deals.iter().filter_map(need).collect();
    let others = if ids.is_empty() {
        HashMap::new()
    } else {
        company_deals(client, &ids, stats).await?
    };
    Ok((deals.iter())
        .map(|(id, start, _)| {
            let from = check_from(*start, today);
            let (Some(start), Some(found)) = (*start, others.get(id)) else {
                return (id.clone(), (from, true));
            };
            let Some(list) = &found.deals else {
                return (id.clone(), (from, false));
            };
            let ends = (list.iter())
                .filter(|d| super::detect::DELIVERY_PIPELINES.contains(&d.pipeline.as_str()))
                .filter(|d| !crate::handlers::cs_dashboard::is_excluded_deal(&d.title, &d.stage))
                .filter(|d| d.contract_start.is_some_and(|s| s < start))
                .filter_map(|d| d.contract_end);
            (id.clone(), (after_previous(from, start, ends), true))
        })
        .collect())
}

/// 周回で付けた下限 (付いていなければ、契約の始まりだけで決める)
pub(crate) fn checked_from(r: &FlowRecord, today: NaiveDate) -> NaiveDate {
    (r.prop(super::detect::CHECK_FROM)
        .and_then(|d| d.parse().ok()))
    .unwrap_or_else(|| check_from(contract_start(r), today))
}

/// 取引の契約の始まりの日
fn contract_start(r: &FlowRecord) -> Option<NaiveDate> {
    jst_day(r.prop(CONTRACT_START)?)
}

/// 解約の取引の会社に、解約 (今のステージに入った時刻) より後に作られた別の取引があるか
async fn mark_newer_company_deals(
    client: &HubSpotClient,
    records: &mut [FlowRecord],
    stats: &mut ReadStats,
) -> Result<(), HubSpotError> {
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    stats.other_calls += ids.len().div_ceil(500) as u32;
    // 一部の取引・会社だけ読めなかったときも失敗にする (読めなかった分を「新しい取引が無い」にしない)
    let companies = client
        .batch_association_ids_complete("deals", "companies", &ids)
        .await?;
    let all_companies: Vec<String> = companies
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let deals_of = if all_companies.is_empty() {
        HashMap::new()
    } else {
        stats.other_calls += all_companies.len().div_ceil(500) as u32;
        client
            .batch_association_ids_complete("companies", "deals", &all_companies)
            .await?
    };
    let many = many_companies(&deals_of);
    let others: Vec<String> = deals_of
        .iter()
        .filter(|(c, _)| !many.contains(c.as_str()))
        .flat_map(|(_, d)| d)
        .filter(|d| !ids.contains(d))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut created: HashMap<String, i64> = HashMap::new();
    // まとめ読みは、読めなかった取引を黙って抜いて返す。返った取引を覚え、返らなかった取引のある会社は確かめられないとする
    let mut returned: BTreeSet<String> = BTreeSet::new();
    if !others.is_empty() {
        stats.other_calls += others.len().div_ceil(100) as u32;
        for r in client.batch_read("deals", &others, &["createdate"]).await? {
            returned.insert(r.id.clone());
            if let Some(t) = r
                .properties
                .get("createdate")
                .and_then(|v| v.as_deref())
                .and_then(parse_hubspot_time)
            {
                created.insert(r.id, t.timestamp_millis());
            }
        }
    }
    for r in records.iter_mut() {
        let churned = r
            .props
            .get(CURRENT_STAGE_ENTERED)
            .and_then(|s| parse_hubspot_time(s))
            .map(|t| t.timestamp_millis());
        let Some(churned) = churned else { continue };
        if (companies.get(&r.id).into_iter().flatten()).any(|c| many.contains(c.as_str())) {
            r.props
                .insert(super::detect::MANY_COMPANY_DEALS.into(), "yes".into());
            continue;
        }
        let newer = companies
            .get(&r.id)
            .into_iter()
            .flatten()
            .flat_map(|c| deals_of.get(c).into_iter().flatten())
            .filter(|d| **d != r.id)
            .any(|d| created.get(d).is_some_and(|t| *t > churned));
        let unread = (companies.get(&r.id).into_iter().flatten())
            .flat_map(|c| deals_of.get(c).into_iter().flatten())
            .any(|d| !ids.contains(d) && !returned.contains(d));
        // 読めた取引に新しい取引があれば、返らない取引が残っていても答えは決まる
        if unread && !newer {
            // 新しい取引か分からない。周回が前の結果を使うか、外して数える
            r.props
                .insert(super::detect::COMPANY_UNVERIFIED.into(), "yes".into());
            continue;
        }
        r.newer_company_deal = Some(newer);
    }
    Ok(())
}

/// 取引が [`COMPANY_DEALS_LIMIT`](super::detect::COMPANY_DEALS_LIMIT) 件以上付いた会社
fn many_companies(deals_of: &HashMap<String, Vec<String>>) -> BTreeSet<&str> {
    deals_of
        .iter()
        .filter(|(_, d)| d.len() >= super::detect::COMPANY_DEALS_LIMIT)
        .map(|(c, _)| c.as_str())
        .collect()
}

/// 取引 1 件の、同じ会社のほかの取引
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DealCompanies {
    /// 取引に付いた会社
    pub companies: Vec<String>,
    /// 同じ会社のほかの取引。確かめられなければ None
    pub deals: Option<std::sync::Arc<Vec<CompanyDeal>>>,
    /// 会社のどれかに取引が多く付いている (別の契約を見分けない。D134)
    pub many: bool,
    /// 会社はあるが、ほかの取引の一部が読み取りで返らなかった (この回は確かめられていない)
    pub unverified: bool,
    /// `unverified` のとき、返ってきた取引だけの一覧 (これだけで答えが決まるなら使う)
    pub partial: Option<std::sync::Arc<Vec<CompanyDeal>>>,
}

/// 取引ごとの、同じ会社のほかの取引 (キャンセル・次の契約を見るため)。会社が無い取引は確かめられない (None)
pub async fn company_deals(
    client: &HubSpotClient,
    ids: &[String],
    stats: &mut ReadStats,
) -> Result<HashMap<String, DealCompanies>, HubSpotError> {
    let uniq = |it: Vec<String>| -> Vec<String> {
        it.into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    stats.other_calls += ids.len().div_ceil(500) as u32;
    let companies = client
        .batch_association_ids_complete("deals", "companies", ids)
        .await?;
    let all_companies = uniq(companies.values().flatten().cloned().collect());
    let deals_of = if all_companies.is_empty() {
        HashMap::new()
    } else {
        stats.other_calls += all_companies.len().div_ceil(500) as u32;
        client
            .batch_association_ids_complete("companies", "deals", &all_companies)
            .await?
    };
    let many = many_companies(&deals_of);
    // 取引の多い会社の取引は読まない (見分けに使わないので)
    let others = uniq(
        (deals_of.iter())
            .filter(|(c, _)| !many.contains(c.as_str()))
            .flat_map(|(_, d)| d.iter().cloned())
            .collect(),
    );
    let mut read: HashMap<String, CompanyDeal> = HashMap::new();
    if !others.is_empty() {
        stats.other_calls += others.len().div_ceil(100) as u32;
        let props = [
            "dealname",
            "pipeline",
            "dealstage",
            "createdate",
            CONTRACT_START,
            CONTRACT_END,
            super::rules::CONTRACT_TYPE,
            CURRENT_STAGE_ENTERED,
        ];
        for r in client.batch_read("deals", &others, &props).await? {
            let get = |k: &str| {
                r.properties
                    .get(k)
                    .and_then(|v| v.as_deref())
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            let deal = CompanyDeal {
                id: r.id.clone(),
                pipeline: get("pipeline"),
                stage: get("dealstage"),
                title: get("dealname"),
                contract_type: get(super::rules::CONTRACT_TYPE),
                stage_entered: parse_hubspot_time(&get(CURRENT_STAGE_ENTERED)),
                created_ms: parse_hubspot_time(&get("createdate"))
                    .map(|t| t.timestamp_millis())
                    .unwrap_or(0),
                contract_start: parse_hubspot_time(&get(CONTRACT_START)).map(|t| t.date_naive()),
                contract_end: parse_hubspot_time(&get(CONTRACT_END)).map(|t| t.date_naive()),
            };
            read.insert(r.id, deal);
        }
    }
    Ok(ids
        .iter()
        .map(|id| {
            let mine = companies.get(id).filter(|c| !c.is_empty());
            if mine.is_some_and(|c| c.iter().any(|c| many.contains(c.as_str()))) {
                let v = DealCompanies {
                    companies: mine.cloned().unwrap_or_default(),
                    many: true,
                    ..Default::default()
                };
                return (id.clone(), v);
            }
            // 会社が付いていない・返らなかった取引がある: 確かめられない
            let list: Option<BTreeMap<&str, CompanyDeal>> = mine.and_then(|c| {
                c.iter()
                    .flat_map(|c| deals_of.get(c).into_iter().flatten())
                    .filter(|d| *d != id)
                    .map(|d| read.get(d).map(|r| (d.as_str(), r.clone())))
                    .collect()
            });
            let unverified = mine.is_some() && list.is_none();
            let partial = unverified.then(|| {
                let got: BTreeMap<&str, CompanyDeal> = (mine.into_iter().flatten())
                    .flat_map(|c| deals_of.get(c).into_iter().flatten())
                    .filter(|d| *d != id)
                    .filter_map(|d| read.get(d).map(|r| (d.as_str(), r.clone())))
                    .collect();
                std::sync::Arc::new(got.into_values().collect())
            });
            let v = DealCompanies {
                companies: mine.cloned().unwrap_or_default(),
                unverified,
                partial,
                deals: list.map(|l| std::sync::Arc::new(l.into_values().collect())),
                many: false,
            };
            (id.clone(), v)
        })
        .collect())
}

/// 求人ごとの記録が、対象の求人 ([`is_target`]) の全部にそろっている取引。
/// 前から公開中の求人・公開終了の求人に記録が無くてもよい (D148・D318)。
/// `froms` は取引ごとの、もう公開中の求人を確かめる始まりの日の下限 ([`checked_from`])
pub async fn complete_listing_records(
    client: &HubSpotClient,
    recorded: &HashMap<&str, std::collections::HashSet<&str>>,
    froms: &HashMap<String, NaiveDate>,
    stats: &mut ReadStats,
) -> Result<std::collections::HashSet<String>, HubSpotError> {
    if recorded.is_empty() {
        return Ok(Default::default());
    }
    let mut deals: Vec<String> = recorded.keys().map(|d| d.to_string()).collect();
    deals.sort();
    stats.other_calls += deals.len().div_ceil(500) as u32;
    let linked = client
        .batch_association_ids_complete("deals", "0-420", &deals)
        .await?;
    // 記録の無い求人だけ、公開の状態と登録された日を読む
    let missing = |deal: &str| -> Vec<String> {
        let has = recorded.get(deal);
        linked
            .get(deal)
            .into_iter()
            .flatten()
            .filter(|l| !has.is_some_and(|h| h.contains(l.as_str())))
            .cloned()
            .collect()
    };
    let mut ids: Vec<String> = deals.iter().flat_map(|d| missing(d)).collect();
    ids.sort();
    ids.dedup();
    let status = listing_states(client, &ids, stats).await?;
    Ok(deals
        .into_iter()
        // 求人が 1 件も結び付いていない取引は、そろったとは言えない
        .filter(|d| linked.get(d).is_some_and(|l| !l.is_empty()))
        .filter(|d| {
            let Some(from) = froms.get(d) else {
                return false;
            };
            (missing(d).iter()).all(|l| {
                status
                    .get(l)
                    .is_some_and(|(s, at)| !is_target(s, *at, *from))
            })
        })
        .collect())
}

#[cfg(test)]
mod value_set_tests {
    use super::*;

    #[test]
    fn 今の値が最初に入った日時を読み_同じ値の書き直しでは動かない() {
        let row = |h: Value| json!({"id": "1", "propertiesWithHistory": {"consultant": h}});
        let h = |v: &str, t: &str| json!({"value": v, "timestamp": t});
        let at = |list: Value| value_set_at(&row(list), "consultant");
        let day = |d: &str| parse_hubspot_time(d).map(|t| t.to_rfc3339());
        assert_eq!(
            at(json!([
                h("201", "2026-12-18T01:00:00Z"),
                h("201", "2026-12-16T01:00:00Z"),
                h("", "2026-12-15T01:00:00Z"),
                h("201", "2026-12-01T01:00:00Z"),
            ])),
            day("2026-12-16T01:00:00Z")
        );
        assert_eq!(at(json!([])), None);
        assert_eq!(value_set_at(&json!({"id": "1"}), "consultant"), None);
    }
}
