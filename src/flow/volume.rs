//! 1 人がさばける量にするための、行の分け方とまとめ方 (D245・D248・D249)。
//!
//! - [`spread`]: 応募の一次対応を、選んだ人に均等に分ける。元の担当 (SV) には件数の 1 行だけ
//! - [`batch`]: リストの配り直しと担当の付け直しを、それぞれ 1 回の作業として 1 行にまとめる
//! - [`fold_carried`]: 前から残っている満了の材料集めを、次の定期 MTG の準備にまとめる
//!
//! 分けた相手だけは途中で変わらないよう監査 DB に覚える ([`Assignments`])。ほかは純粋関数。

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::NaiveDate;
use serde::Serialize;
use ts_rs::TS;

use super::detect::{BusinessCalendar, OwnerInfo, INSTEAD_LABEL, TOTAL_KEY};
use super::members::{parse_key, FlowMember};
use super::rules::{people_of_role, Aggregate, ResolvedRule};
use super::worker::{is_carried, FoldedRow};
use super::{AssigneeSource, FlowTask};
use crate::audit::AuditDb;
use crate::db::turso_http::ToSqlTurso;

/// まとめた行 (1 回の作業) の key の末尾
const BATCH: &str = ":batch";
/// ほかの決まりの件数を足した行の key の末尾 ([`add_counts`])
const JOINED: &str = ":joined";
/// 担当の付け直しを 1 行にまとめる役割 (D248)
const REASSIGN_ROLE: &str = "事業部長";
/// 付け直しの行の番号 (架電の工程に出す)
const REASSIGN_RULE: &str = "J04";
/// 分けた相手を覚えておく日数 (見る範囲は 7 日なので、それより長く)
pub(crate) const KEEP_DAYS: i64 = 60;

/// まとめた行の中の 1 まとまり。開くと、その中の取引が並ぶ
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct FlowMemberPart {
    /// 中を読むときの番号 (`GET /api/flow/tasks/{key}/members`)
    pub key: String,
    pub title: String,
    pub count: u32,
}

/// 行の key → 中のまとまり
pub(crate) type Parts = HashMap<String, Vec<FlowMemberPart>>;
/// 行の key → 並べる取引・応募
pub(crate) type Lists = HashMap<String, Vec<FlowMember>>;

// ---------------------------------------------------------------------------
// 応募の一次対応を分ける (D245)
// ---------------------------------------------------------------------------

/// 応募 → 分けた相手。再起動しても変わらないよう、監査 DB の `flow_applicant_assignees` に残す
#[derive(Debug, Default)]
pub(crate) struct Assignments {
    loaded: bool,
    by_id: HashMap<String, Assigned>,
    /// まだ書けていない応募
    unsaved: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Assigned {
    email: String,
    /// 応募が来た日
    day: NaiveDate,
}

impl Assignments {
    /// 前に分けた相手を読む (読めるまで周回ごとに試す)。監査 DB が無ければ手元だけで覚える。読めたら真
    pub(crate) async fn load(&mut self, audit: Option<&AuditDb>, today: NaiveDate) -> bool {
        if self.loaded {
            return true;
        }
        let Some(audit) = audit.cloned() else {
            self.loaded = true;
            return true;
        };
        let since = (today - chrono::Duration::days(KEEP_DAYS)).to_string();
        let rows = tokio::task::spawn_blocking(move || {
            audit.turso().query(
                "SELECT applicant_id, email, day FROM flow_applicant_assignees WHERE day >= ?1",
                &[&since],
            )
        })
        .await;
        let Ok(Ok(rows)) = rows else {
            return false;
        };
        for r in rows {
            let text = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or("");
            if let Ok(day) = text("day").parse() {
                let email = text("email").to_string();
                (self.by_id).insert(text("applicant_id").to_string(), Assigned { email, day });
            }
        }
        self.loaded = true;
        true
    }

    /// 新しく分けた分をまとめて 1 文で書く (200 件ごと)。書けなければ次の周回でもう一度書く
    pub(crate) async fn save(&mut self, audit: Option<&AuditDb>) {
        let ids: Vec<String> = self.unsaved.iter().cloned().collect();
        let Some(audit) = audit.filter(|_| !ids.is_empty()) else {
            self.unsaved.clear();
            return;
        };
        let now = chrono::Utc::now().to_rfc3339();
        for chunk in ids.chunks(200) {
            let rows: Vec<(String, String, String)> = (chunk.iter())
                .filter_map(|id| {
                    let a = self.by_id.get(id)?;
                    Some((id.clone(), a.email.clone(), a.day.to_string()))
                })
                .collect();
            let (audit, now) = (audit.clone(), now.clone());
            let saved = tokio::task::spawn_blocking(move || {
                let marks: Vec<String> = (0..rows.len())
                    .map(|i| format!("(?{}, ?{}, ?{}, ?1)", i * 3 + 2, i * 3 + 3, i * 3 + 4))
                    .collect();
                let mut params: Vec<&dyn ToSqlTurso> = vec![&now];
                for (id, email, day) in &rows {
                    params.extend([id as &dyn ToSqlTurso, email, day]);
                }
                audit.turso().execute(
                    &format!(
                        "INSERT INTO flow_applicant_assignees (applicant_id, email, day, assigned_at) VALUES {}
                         ON CONFLICT(applicant_id) DO UPDATE SET email = excluded.email, assigned_at = excluded.assigned_at",
                        marks.join(", ")
                    ),
                    &params,
                )
            })
            .await;
            match saved {
                Ok(Ok(())) => self.unsaved.retain(|id| !chunk.contains(id)),
                _ => {
                    tracing::warn!(
                        "flow: 応募を分けた相手を残せませんでした (次の周回でもう一度書きます)"
                    );
                    return;
                }
            }
        }
    }

    /// まだ相手の決まっていない応募 (選んだ人から外れた人の分も) を、応募の日ごとに一番少ない人へ。
    /// 同じ数なら、いま残っている応募の少ない人
    fn assign(&mut self, open: &[(String, NaiveDate)], people: &[String]) {
        let mut open: Vec<&(String, NaiveDate)> = open.iter().collect();
        open.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        let mut per_day: HashMap<(NaiveDate, String), u32> = HashMap::new();
        for a in self.by_id.values() {
            *per_day.entry((a.day, a.email.clone())).or_default() += 1;
        }
        let mut left: HashMap<String, u32> = HashMap::new();
        let keeps = |a: Option<&Assigned>| a.filter(|a| people.contains(&a.email)).cloned();
        for (id, _) in &open {
            if let Some(a) = keeps(self.by_id.get(id)) {
                *left.entry(a.email).or_default() += 1;
            }
        }
        for (id, day) in open {
            if keeps(self.by_id.get(id)).is_some() {
                continue;
            }
            let Some(to) = (people.iter()).min_by_key(|p| {
                let day_n = per_day.get(&(*day, (*p).clone())).copied();
                (day_n.unwrap_or(0), left.get(*p).copied().unwrap_or(0), *p)
            }) else {
                return;
            };
            *per_day.entry((*day, to.clone())).or_default() += 1;
            *left.entry(to.clone()).or_default() += 1;
            let a = Assigned {
                email: to.clone(),
                day: *day,
            };
            self.by_id.insert(id.clone(), a);
            self.unsaved.insert(id.clone());
        }
    }

    fn email_of(&self, id: &str) -> Option<&str> {
        self.by_id.get(id).map(|a| a.email.as_str())
    }
}

/// 一次対応を分ける相手 (確かめた役割の人のうち、HubSpot で退職になっていない人)
pub(crate) fn people(
    rule: &ResolvedRule,
    roles: &BTreeMap<String, String>,
    owners: &HashMap<String, OwnerInfo>,
) -> Vec<String> {
    let Some(spec) = &rule.rule.spread else {
        return Vec::new();
    };
    let mut out = people_of_role(roles, &spec.role);
    out.retain(|e| {
        let mut same = (owners.values()).filter(|o| o.email.trim().eq_ignore_ascii_case(e));
        let found = same.clone().next().is_some();
        !found || same.any(|o| o.active)
    });
    out
}

/// 1 件ずつの行を `people` に分け、元の担当には件数の 1 行だけを残す。
/// `people` が空 (まだ選ばれていない・前に分けた相手を読めていない) なら、件数の 1 行だけにし、`why` を添える
#[allow(clippy::too_many_arguments)]
pub(crate) fn spread(
    rule: &ResolvedRule,
    tasks: &mut Vec<FlowTask>,
    people: &[String],
    why: &str,
    assigned: &mut Assignments,
    owners: &HashMap<String, OwnerInfo>,
    today: NaiveDate,
    lists: &mut Lists,
) {
    let Some(spec) = &rule.rule.spread else {
        return;
    };
    let (mut own, rest): (Vec<FlowTask>, Vec<FlowTask>) = (std::mem::take(tasks).into_iter())
        // 「前から残っている分」の件数の行 (同じ番号) は分けない (D236)
        .partition(|t| t.junction == rule.rule.id && t.count.is_none());
    *tasks = rest;
    // 新しい応募が先
    own.sort_by(|a, b| (&b.started_at, &b.object_id).cmp(&(&a.started_at, &a.object_id)));
    let Some(first) = own.first() else {
        return;
    };
    let key = format!("{}:owner:{TOTAL_KEY}", rule.rule.id);
    let late = own.iter().filter(|t| is_late(t, today)).count();
    let count = own.len() as u32;
    let mut action = spec.action.clone();
    if late > 0 {
        action.push_str(&format!("（うち期限を過ぎた分 {late} 件）"));
    }
    if people.is_empty() {
        action.push_str(&format!("（{why}ので、人に分けて出していません）"));
    }
    let oldest = own.last().map(|t| t.started_at.clone());
    let worst = own.iter().max_by_key(|t| t.overdue_days);
    let total = FlowTask {
        key: key.clone(),
        action,
        object_id: String::new(),
        title: "全員の分".into(),
        started_at: oldest.unwrap_or_default(),
        due_on: worst.map(|t| t.due_on.clone()).unwrap_or_default(),
        overdue_days: worst.map_or(0, |t| t.overdue_days),
        count: Some(count),
        has_draft: false,
        can_mark_done: false,
        hubspot_url: first
            .hubspot_url
            .split("/record/")
            .next()
            .map(|head| format!("{head}/objects/0-421/views/all/list"))
            .unwrap_or_default(),
        app_url: Some("/app/crm?crmMode=applicants".into()),
        ..first.clone()
    };
    lists.insert(key, own.iter().map(|t| member(t, String::new())).collect());
    tasks.push(total);
    if people.is_empty() {
        return;
    }
    let open: Vec<(String, NaiveDate)> = (own.iter())
        .filter_map(|t| Some((t.object_id.clone(), t.started_at.get(..10)?.parse().ok()?)))
        .collect();
    assigned.assign(&open, people);
    let name_of = |email: &str| {
        (owners.values())
            .find(|o| o.email.trim().eq_ignore_ascii_case(email) && !o.name.trim().is_empty())
            .map_or_else(|| spec.role.clone(), |o| o.name.clone())
    };
    // 休みの人の分が止まっていても気づけるように、残りの一番多い人を添える
    let mut left: BTreeMap<&str, u32> = BTreeMap::new();
    for t in &own {
        if let Some(e) = assigned.email_of(&t.object_id) {
            *left.entry(e).or_default() += 1;
        }
    }
    let most = left
        .iter()
        .max_by_key(|(e, n)| (**n, std::cmp::Reverse(**e)));
    if let (Some((e, n)), Some(total)) = (most, tasks.last_mut()) {
        total
            .action
            .push_str(&format!("（一番多く残っている人: {} {n} 件）", name_of(e)));
    }
    for mut t in own {
        let Some(email) = assigned.email_of(&t.object_id) else {
            continue;
        };
        let name = name_of(email);
        t.assignee_email = Some(email.to_string());
        t.assignee_name = Some(name);
        t.assignee_missing = false;
        t.assignee_source = AssigneeSource::Confirmed;
        tasks.push(t);
    }
}

fn is_late(t: &FlowTask, today: NaiveDate) -> bool {
    t.overdue_days > 0 || (!t.due_on.is_empty() && t.due_on < today.to_string())
}

fn member(t: &FlowTask, note: String) -> FlowMember {
    FlowMember {
        id: t.object_id.clone(),
        title: t.title.clone(),
        since: t.started_at.chars().take(10).collect(),
        hubspot_url: t.hubspot_url.clone(),
        note,
    }
}

// ---------------------------------------------------------------------------
// 1 回の作業として 1 行にまとめる (D248)
// ---------------------------------------------------------------------------

/// 配る前のリスト (`holding.one_row`) と、事業部長に代わりに出した担当の付け直しを、それぞれ 1 行にまとめる。
/// 前から残っている分も一緒にし、行は「前から残っているもの」に畳まない
pub(crate) fn batch(
    rules: &[ResolvedRule],
    tasks: &mut Vec<FlowTask>,
    go_live: Option<NaiveDate>,
    cal: &BusinessCalendar,
    today: NaiveDate,
    parts: &mut Parts,
    lists: &mut Lists,
) {
    let when = |rows: &[FlowTask]| -> (String, String, u32) {
        // 新しい分の期限。前から残っている分だけなら、動かし始める日
        let floor = go_live.unwrap_or(NaiveDate::MIN);
        let day = |s: &str| s.get(..10).and_then(|d| d.parse::<NaiveDate>().ok());
        let start = rows.iter().filter_map(|t| day(&t.started_at)).min();
        let due = (rows.iter().filter_map(|t| day(&t.due_on)))
            .min()
            .unwrap_or(today)
            .max(cal.on_or_after(floor.max(NaiveDate::from_ymd_opt(2000, 1, 1).unwrap_or(today))));
        (
            super::detect::midnight(start.unwrap_or(today).max(floor)).to_rfc3339(),
            due.to_string(),
            cal.between(due, today),
        )
    };
    for rule in rules.iter().filter(|r| {
        r.rule.aggregate == Some(Aggregate::Holding)
            && r.rule.holding.as_ref().is_some_and(|h| h.one_row)
    }) {
        let (rows, rest): (Vec<FlowTask>, Vec<FlowTask>) =
            (std::mem::take(tasks).into_iter()).partition(|t| t.junction == rule.rule.id);
        *tasks = rest;
        let Some(first) = rows.first().cloned() else {
            continue;
        };
        let key = format!("{}{BATCH}", rule.rule.id);
        let total: u32 = rows.iter().filter_map(|t| t.count).sum();
        let (started_at, due_on, overdue_days) = when(&rows);
        let people: HashSet<&str> = (rows.iter())
            .filter_map(|t| parse_key(&t.key).map(|(_, owner, _)| owner))
            .collect();
        tasks.push(FlowTask {
            title: format!("配る前のリスト（{} 人分）", people.len()),
            action: format!("{}（合わせて {total} 件）", rule.rule.action),
            app_url: Some(super::links::row_url(&key)),
            started_at,
            due_on,
            overdue_days,
            count: None,
            carried_count: None,
            key: key.clone(),
            ..first
        });
        parts.insert(key, rows.iter().map(|t| part(t, go_live)).collect());
    }
    // 担当の付け直し
    let (rows, rest): (Vec<FlowTask>, Vec<FlowTask>) = (std::mem::take(tasks).into_iter())
        .partition(|t| {
            // 商談の日がある行は、件数に埋もれないよう 1 件ずつ残す (D257)
            t.assignee_source == AssigneeSource::Instead
                && t.meeting_on.is_none()
                && t.assignee_name.as_deref() == Some(REASSIGN_ROLE)
        });
    *tasks = rest;
    let Some(first) = rows.first().cloned() else {
        return;
    };
    let key = format!("{REASSIGN_RULE}{BATCH}");
    let mut inside: Vec<FlowMemberPart> = Vec::new();
    let mut ones: BTreeMap<String, Vec<&FlowTask>> = BTreeMap::new();
    for t in &rows {
        match t.count {
            Some(_) => inside.push(part(t, go_live)),
            None => ones.entry(plain_label(t).to_string()).or_default().push(t),
        }
    }
    for (label, list) in ones {
        let id = list.first().map(|t| t.junction.clone()).unwrap_or_default();
        let part_key = format!("{key}:{id}");
        inside.push(FlowMemberPart {
            key: part_key.clone(),
            title: label,
            count: list.len() as u32,
        });
        (lists.entry(part_key).or_default()).extend(list.iter().map(|t| member(t, String::new())));
    }
    let total: u32 = inside.iter().map(|p| p.count).sum();
    let (started_at, due_on, overdue_days) = when(&rows);
    tasks.push(FlowTask {
        junction: REASSIGN_RULE.into(),
        junction_label: "担当の付け直し".into(),
        step_from: "担当が退職した・空になった".into(),
        title: format!("退職した人の名前のまま・担当が空の取引（{} 種類）", inside.len()),
        action: format!(
            "HubSpot で担当をまとめて付け直す（合わせて {total} 件。同じ取引が 2 つの種類に入ることがあります）"
        ),
        app_url: Some(super::links::row_url(&key)),
        object_type: super::FlowObjectType::Deal,
        object_id: String::new(),
        hubspot_url: deals_list(&first.hubspot_url),
        started_at,
        due_on,
        overdue_days,
        count: None,
        carried_count: None,
        has_draft: false,
        can_mark_done: false,
        meeting_on: None,
        ends_on: None,
        key: key.clone(),
        ..first
    });
    parts.insert(key, inside);
}

/// 担当ごとの件数を、同じ担当の別の件数の行に足す ([`super::rules::Rule::add_count_to`])。開くと、決まりごとに分けて並ぶ。
/// 相手の行が無い人 (まだ数えていない・1 件も無い)・「前から残っているもの」かが違う行・担当の付け直しの行は足さない
pub(crate) fn add_counts(
    rules: &[ResolvedRule],
    tasks: &mut Vec<FlowTask>,
    go_live: Option<NaiveDate>,
    parts: &mut Parts,
) {
    for rule in rules {
        let Some(spec) = &rule.rule.add_count_to else {
            continue;
        };
        let plain = |t: &FlowTask, id: &str| {
            t.junction == id
                && t.count.is_some()
                && t.assignee_email.is_some()
                && t.assignee_source != AssigneeSource::Instead
        };
        let owner_of = |t: &FlowTask| parse_key(&t.key).map(|(_, owner, _)| owner.to_string());
        let (own, rest): (Vec<FlowTask>, Vec<FlowTask>) =
            (std::mem::take(tasks).into_iter()).partition(|t| plain(t, &rule.rule.id));
        *tasks = rest;
        for t in own {
            let Some(into) = tasks.iter_mut().find(|p| {
                plain(p, &spec.rule)
                    && !p.key.ends_with(JOINED)
                    && p.assignee_email == t.assignee_email
                    // 退職した人の行は、別々の人の分でも同じ人 (事業部長) に出る
                    && owner_of(p) == owner_of(&t)
                    && is_carried(p, go_live) == is_carried(&t, go_live)
            }) else {
                tasks.push(t);
                continue;
            };
            let named = |t: &FlowTask| FlowMemberPart {
                title: t.junction_label.clone(),
                ..part(t, None)
            };
            let inside = vec![named(into), named(&t)];
            let n = t.count.unwrap_or(0);
            let key = format!("{}{JOINED}", into.key);
            // 行を開いた形へ飛ぶ行は、新しい番号の行を開く
            if into.app_url.as_deref() == Some(super::links::row_url(&into.key).as_str()) {
                into.app_url = Some(super::links::row_url(&key));
            }
            into.key = key;
            into.count = Some(into.count.unwrap_or(0) + n);
            into.carried_count = match (into.carried_count, t.carried_count) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
            };
            // かける前に確かめる件数など、足す行に添えてある文も移す
            let added = t.action.strip_prefix(&rule.rule.action).unwrap_or("");
            let added = match added.strip_prefix("（うち ") {
                Some(rest) => format!("。その中の {rest}"),
                None => format!("）{added}"),
            };
            into.action = format!("{}（うち {n} 件は、{}{added}", into.action, spec.note);
            // 始まりと期限は早い方
            if t.started_at < into.started_at {
                into.started_at = t.started_at;
            }
            if t.due_on < into.due_on {
                into.due_on = t.due_on;
                into.overdue_days = t.overdue_days;
            }
            parts.insert(into.key.clone(), inside);
        }
    }
}

fn deals_list(url: &str) -> String {
    let head = url.split("/record/").next().unwrap_or(url);
    let head = head.split("/objects/").next().unwrap_or(head);
    format!("{head}/objects/0-3/views/all/list")
}

fn plain_label(t: &FlowTask) -> &str {
    let l = t.junction_label.as_str();
    l.strip_suffix(INSTEAD_LABEL).unwrap_or(l)
}

fn part(t: &FlowTask, go_live: Option<NaiveDate>) -> FlowMemberPart {
    let old = if is_carried(t, go_live) {
        "・前から残っている分"
    } else {
        ""
    };
    let what = match t.assignee_source {
        AssigneeSource::Instead => plain_label(t).to_string(),
        _ => t.title.clone(),
    };
    FlowMemberPart {
        key: t.key.clone(),
        title: format!("{what}{old}"),
        count: t.count.unwrap_or(1),
    }
}

// ---------------------------------------------------------------------------
// 前から残っている満了の材料集め (D249)
// ---------------------------------------------------------------------------

/// 「前から残っているもの」の行を、同じ取引・同じ担当に出ている別の決まりの行にまとめる。
/// 次の MTG の予定が分かっている取引 (`waiting`) は、準備の行が出るまで隠す。
/// `done` は、まとめる先の行を「済み」にした取引 (戻さない)。まとめる先の無い取引の行は残す。
/// `folded` には、まとめた先の行に下書きも並べるため、消えた行を足す。
/// 同じ下書きの付いた別の行 (継続 MTG など) が同じ人に出ていれば足さない (1 つの行だけに出す)
pub(crate) fn fold_carried(
    rule: &ResolvedRule,
    tasks: &mut Vec<FlowTask>,
    go_live: Option<NaiveDate>,
    waiting: &HashSet<String>,
    done: &HashSet<String>,
    folded: &mut HashMap<String, Vec<FoldedRow>>,
) -> usize {
    let Some(spec) = &rule.rule.fold_carried_into else {
        return 0;
    };
    let mut into: HashMap<String, Option<FoldedRow>> = HashMap::new();
    let mut gone: HashSet<String> = HashSet::new();
    let mut hidden = 0;
    for t in (tasks.iter()).filter(|t| t.junction == rule.rule.id && is_carried(t, go_live)) {
        let partner = spec.rules.iter().find_map(|id| {
            tasks.iter().find(|p| {
                p.junction == *id
                    && !p.key.contains(super::detect::HELD_ON)
                    && p.object_id == t.object_id
                    && p.assignee_email == t.assignee_email
            })
        });
        if let Some(p) = partner {
            let shown = tasks.iter().any(|o| {
                o.key != t.key
                    && o.key != p.key
                    && o.object_id == t.object_id
                    && o.assignee_email == t.assignee_email
                    && has_all_drafts(&o.junction, &t.junction)
            });
            into.insert(
                p.key.clone(),
                (!shown).then(|| FoldedRow {
                    rule: t.junction.clone(),
                    started_at: t.started_at.clone(),
                }),
            );
        } else if !waiting.contains(&t.object_id) && !done.contains(&t.object_id) {
            continue;
        } else if !done.contains(&t.object_id) {
            hidden += 1;
        }
        gone.insert(t.key.clone());
    }
    tasks.retain(|t| !gone.contains(&t.key));
    for t in tasks.iter_mut() {
        if let Some(from) = into.remove(&t.key) {
            t.title = format!("{}（{}）", t.title, spec.note);
            if let Some(from) = from {
                folded.entry(t.key.clone()).or_default().push(from);
            }
        }
    }
    hidden
}

/// `junction` の行に、`of` の行の下書きが全部付くか
fn has_all_drafts(junction: &str, of: &str) -> bool {
    use super::drafts::for_junction;
    for_junction(of).all(|d| for_junction(junction).any(|x| x.id() == d.id()))
}
