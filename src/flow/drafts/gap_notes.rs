//! 6-6 通しの試験で見つかった切れ目の行 (J08c・J08e・J09b・J09c・J13c・J14c・J15d・J19c・J24b・J24c) に添える短い説明。
//!
//! 何を見て、何をすれば行が消えるかを出す。担当ごとに 1 行にまとめた決まり (J08c・J08e・J09b・J14c) では、
//! 数えた取引の一覧も出す。読むだけで、HubSpot に書かない・送らない。AI は呼ばない。

use std::collections::{HashMap, HashSet};

use chrono::DateTime;

use super::cs_facts::jp_day;
use super::meeting_followup::meeting_note::prop;
use super::*;
use crate::flow::detect::{detect, parse_hubspot_time, DetectCtx, CARRIED_SUFFIX, WINBACK_NOTES};
use crate::flow::read::{read_pipelines, read_rule, ReadStats};
use crate::flow::rules::{resolve, Condition, Pipelines, ResolvedRule};
use crate::flow::worker::{apply_winback, is_carried, FlowState};
use crate::flow::FlowObjectType;

pub static DRAFTER: GapNotes = GapNotes;

/// 並べる取引の数
const ROWS: usize = 50;

pub struct GapNotes;

/// 契約の行に添える取引の項目 (最初の 2 つは日付。続きの契約の行だけ、条件の 2 つも出す)
const CONTRACT_FIELDS: [(&str, &str); 4] = [
    ("契約開始日", "contract_start_date"),
    ("契約満了日", "contract_expiration_date"),
    ("プラン", "contract_plan"),
    ("金額", "amount"),
];

/// (決まりID, 見る所, 消える条件)
const NOTES: &[(&str, &str, &str)] = &[
    (
        "J08c",
        "FS次回アクション日・再架電日・次回架電日の一番新しい日と、最後の活動の日を見ます。今のステージに入る前の古い日は、予定とみなしていません。",
        "FS次回アクション日に今日以降の日を入れる、または商談のステージを進める・失注にすると、一覧から外れます。予定が空のものは、架電やメモを残すと 14 日のあいだ外れます。",
    ),
    (
        "J08e",
        "FS次回アクション日・再架電日・次回架電日の一番新しい日と、最後の活動の日を見ます。今のステージに入る前の古い日は、予定とみなしていません。",
        "再架電日か FS次回アクション日に今日以降の日を入れる、または次のステージへ進める・失注にすると、一覧から外れます。予定が空のものは、架電やメモを残すと 14 日のあいだ外れます。",
    ),
    (
        "J08d",
        "FS次回アクション日・再架電日・次回架電日の一番新しい日と、キャンセルのステージに入った日を見ます。どれも空のものも入っています。",
        "FS次回アクション日に今日以降の日を入れる、または日を取り直してアポ日確定などへ移すと、一覧から外れます。",
    ),
    (
        "J09b",
        "次回架電日・再架電日・FS次回アクション日の一番新しい日と、「商談未実施処理」（リクロジエージェントは「アポ再調整」）に入った日を見ます。どれも空のものも入っています。",
        "次回架電日か再架電日に今日以降の日を入れる、または日を取り直してアポ日確定・アポ確定へ移すと、一覧から外れます。",
    ),
    (
        "J09c",
        "「商談実施処理」に入ってから 2 営業日たった取引です。",
        "商談の結果に合うステージ（ヨミか失注）へ移すと、1 時間ほどで消えます。",
    ),
    (
        "J13c",
        "返ってきた申込書の確かめ（業務管理部）が「済み」になり、商談が A ヨミのままの取引です。",
        "申込書がこの商談のものだと確かめて「成約」へ移すと消えます。違う申込書だったときは、業務管理部が「申込書が返ってきた」の「済み」を戻すか、「申込書が返った日」を取り消すと消えます。",
    ),
    (
        "J14c",
        "契約締結のままの取引の、FS次回アクション日・再架電日・次回架電日の一番新しい日と、最後の活動の日を見ます。契約締結に入る前の古い日は、予定とみなしていません。",
        "再架電日か FS次回アクション日に今日以降の日を入れると、一覧から外れます。予定が空のものは、架電やメモを残すと 30 日のあいだ外れます。",
    ),
    (
        "J15d",
        "業務管理部が 1 次チェックで差し戻した計上の取引です。下の「申込書との照合」に、申込書と違う所・空の所が並びます。差し戻した理由は、取引のメモや業務管理部に確かめてください。",
        "直して、1 次チェックのステージへ戻すと消えます。業務管理部に「計上の 1 次チェック」がもう一度出ます。",
    ),
    (
        "J19c",
        "同じ会社に、この契約の前まで続いていた納品管理の契約があるので、担当決定の案内・引き継ぎ・初回 MTG の行は出していません。前の契約から変わる条件と、次の MTG の日を確かめます。",
        "確かめたら「済み」を押すか、運用中のステージへ移すと消えます。「済み」を押しても、契約が始まってから同じステージのままなら、もう一度出ます。新しいお客様や別の拠点の契約だったら、引き継ぎと初回 MTG を別に進めてください。",
    ),
    (
        "J24b",
        "契約の満了日を過ぎています（継続のヨミが入っていない契約も入ります）。継続のヨミのままの契約は、満了 14 日前から入ります。顧客の返事と、次の契約の申し込みがあるかを見ます。",
        "続けるなら「継続済」、終わるなら理由に合う「解約済」へ移すと消えます。満了日が違っていたら、契約満了日を直すと消えます。",
    ),
    (
        "J24c",
        "同じ会社の、納品管理と商談の取引を見ます。この契約より後に始まる取引が見つかっていません（求人追加などのオプションは数えていません）。",
        "次の契約の取引を作り、契約開始日を入れると、1 時間ほどで消えます。会社が HubSpot に 2 つある・別の取引で続けているときは、取引があることを確かめて「済み」を押してください。次の契約が見つからないままなら、5 営業日でもう一度出ます。",
    ),
];

impl Drafter for GapNotes {
    fn id(&self) -> &'static str {
        "gap_notes"
    }
    fn label(&self) -> &'static str {
        "見る所と、消える条件"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &[
            "J08c", "J08e", "J08d", "J09b", "J09c", "J13c", "J14c", "J15d", "J19c", "J24b", "J24c",
        ]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let Some((_, look, gone)) = NOTES.iter().find(|(j, ..)| *j == task.junction) else {
                return Ok(vec![]);
            };
            let mut d = FlowDraft {
                id: "note".into(),
                kind: FlowDraftKind::Checklist,
                audience: FlowAudience::All,
                title: task.junction_label.clone(),
                body_text: Some(format!("見る所: {look}\n消える条件: {gone}")),
                ..Default::default()
            };
            match owner_of_key(&task.key) {
                Some((owner, carried)) => {
                    let pipelines = match FlowState::global().pipelines().await {
                        Some(p) => p,
                        None => read_pipelines(ctx.hubspot()?, &mut ReadStats::default()).await?,
                    };
                    let rows = rows_of(ctx, &task.junction, owner, carried, &pipelines).await?;
                    list_rows(&mut d, &rows);
                }
                None if task.object_type == FlowObjectType::Deal && !task.object_id.is_empty() => {
                    let fields: &[(&str, &str)] = match task.junction.as_str() {
                        "J09c" | "J13c" | "J15d" => &[],
                        // 金額が並ぶので、担当と管理者だけに見せる
                        "J19c" => {
                            d.audience = FlowAudience::Owner;
                            &CONTRACT_FIELDS
                        }
                        _ => &CONTRACT_FIELDS[..2],
                    };
                    if fields.is_empty() {
                        return Ok(vec![d]);
                    }
                    let names: Vec<&str> = fields.iter().map(|(_, n)| *n).collect();
                    let deal = ctx
                        .hubspot()?
                        .get_object("deals", &task.object_id, &names)
                        .await?;
                    for (label, name) in fields {
                        d.fields.push(FlowDraftField {
                            label: label.to_string(),
                            current: prop(&deal, name).map(String::from),
                            proposed: None,
                            source: "HubSpot の取引".into(),
                        });
                    }
                }
                None => {}
            }
            Ok(vec![d])
        })
    }
}

/// 担当ごとの行の key から (担当者 ID, 動かし始める前からの分か)
fn owner_of_key(key: &str) -> Option<(&str, bool)> {
    let (_, rest) = key.split_once(":owner:")?;
    Some(match rest.strip_suffix(CARRIED_SUFFIX) {
        Some(id) => (id, true),
        None => (rest, false),
    })
}

/// 担当ごとにまとめた決まりを、この担当の 1 件ごとの決まりにする
fn per_deal(rule: &ResolvedRule, owner: &str) -> ResolvedRule {
    let mut one = rule.clone();
    if let Some(p) = rule.rule.aggregate_owner_property() {
        let property = p.to_string();
        one.rule.conditions.push(if owner == "none" {
            Condition::Empty { property }
        } else {
            Condition::Eq {
                property,
                value: owner.into(),
            }
        });
    }
    one.rule.aggregate = None;
    one
}

/// 行に数えた取引
#[derive(Default)]
struct Rows {
    tasks: Vec<FlowTask>,
    truncated: bool,
    /// 取引ごとの、かける前に確かめること (D202)
    notes: HashMap<String, String>,
    /// 架電禁止の会社でないかを確かめられなかった件数
    unverified: usize,
}

/// この担当の行に数えた取引を、周回と同じ決まりで読み直す
async fn rows_of(
    ctx: &DraftCtx,
    junction: &str,
    owner: &str,
    carried: bool,
    pipelines: &Pipelines,
) -> Result<Rows, DraftError> {
    let (cfg, cal) = ctx.flow_rules().await;
    let (rules, _) = resolve(&cfg, pipelines);
    let rule = rules
        .iter()
        .find(|r| r.rule.id == junction)
        .ok_or_else(|| DraftError("決まりの表にこの行がありません".into()))?;
    let one = per_deal(rule, owner);
    let today = ctx.now.date_naive();
    let mut stats = ReadStats::default();
    let mut read = read_rule(
        ctx.hubspot()?,
        &one,
        pipelines,
        today,
        &cal,
        cfg.lookback_days,
        &mut stats,
    )
    .await?;
    // 架電禁止の会社は、周回と同じ答えで外す (答えの無い取引だけを確かめる)
    let mut unverified = 0;
    if one.rule.checks_no_call() {
        let n = read.records.len();
        let prev = FlowState::global().rule_records(junction);
        let c = apply_winback(
            ctx.hubspot()?,
            &one,
            &mut read.records,
            prev.as_deref().map(Vec::as_slice),
            ctx.now,
            today,
            &cal,
            &cfg.no_call_stages,
            cfg.lookback_days,
            n,
            &mut stats,
        )
        .await;
        unverified = c.unread + c.pending;
    }
    let notes = (read.records.iter())
        .filter_map(|r| Some((r.id.clone(), r.prop(WINBACK_NOTES)?.to_string())))
        .collect();
    let dctx = DetectCtx {
        now: ctx.now,
        cal: &cal,
        roles: &cfg.roles,
        role_candidates: &cfg.role_candidates,
        owners: &HashMap::new(),
        fallback_email: "",
        portal_id: &crate::hubspot::deep_link::hubspot_portal_id(),
        done: &HashSet::new(),
        marked: &Default::default(),
        default_lookback_days: cfg.lookback_days,
        go_live: cfg.go_live_date,
    };
    let mut tasks = detect(&one, &read.records, &dctx).tasks;
    tasks.retain(|t| is_carried(t, cfg.go_live_date) == carried);
    tasks.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    Ok(Rows {
        tasks,
        truncated: read.truncated,
        notes,
        unverified,
    })
}

fn list_rows(d: &mut FlowDraft, read: &Rows) {
    let rows = &read.tasks;
    d.title = format!("{}（{} 件）", d.title, rows.len());
    if rows.is_empty() && read.unverified == 0 {
        d.warnings
            .push("いま当てはまる取引はありません。次の読み直しで、この行は消えます".into());
    }
    if read.unverified > 0 {
        d.warnings.push(format!(
            "架電禁止の会社でないかを確かめ中の取引が {} 件あります（並べていません）",
            read.unverified
        ));
    }
    if read.truncated {
        d.warnings
            .push("件数が多く、途中までしか読めていません".into());
    }
    if rows.len() > ROWS {
        d.warnings
            .push(format!("古いものから {ROWS} 件だけ並べています"));
    }
    d.sources = rows
        .iter()
        .take(ROWS)
        .map(|t| {
            let since = DateTime::parse_from_rfc3339(&t.started_at)
                .ok()
                .or_else(|| parse_hubspot_time(&t.started_at))
                .map(|s| format!("（{} から）", jp_day(s.date_naive())))
                .unwrap_or_default();
            FlowDraftSource {
                label: match read.notes.get(&t.object_id) {
                    Some(n) => format!("{}{since}（{n}）", t.title),
                    None => format!("{}{since}", t.title),
                },
                url: Some(t.hubspot_url.clone()).filter(|u| u.starts_with("https://")),
                audience: FlowAudience::All,
                ..Default::default()
            }
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::rules::FlowConfig;

    #[test]
    fn まとめた行の_key_から担当を読み_1件ごとの決まりにする() {
        assert_eq!(owner_of_key("J08c:owner:101"), Some(("101", false)));
        assert_eq!(owner_of_key("J09b:owner:none:before"), Some(("none", true)));
        assert_eq!(owner_of_key("J24b:900:1"), None);
        let (rules, _) = resolve(
            &FlowConfig::default_rules(),
            &crate::flow::tests::pipelines(),
        );
        let rule = rules.iter().find(|r| r.rule.id == "J08c").unwrap();
        let one = per_deal(rule, "101");
        assert!(one.rule.aggregate.is_none());
        assert!(one.rule.conditions.contains(&Condition::Eq {
            property: "hubspot_owner_id".into(),
            value: "101".into(),
        }));
    }

    #[test]
    fn 説明は出す決まりの全部にある() {
        let ids: Vec<&str> = NOTES.iter().map(|(j, ..)| *j).collect();
        assert_eq!(ids, DRAFTER.junctions());
    }
}
