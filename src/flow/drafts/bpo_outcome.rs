//! 2-4 BPO の取引を「商談実施処理」「商談未実施処理」へ移す案 (J09)。
//!
//! 商談の翌営業日に BPO のアポ日確定のまま残っている取引について、商談が実施されたかを証拠から読み、
//! 移す先と根拠を示す。**証拠が 1 つも無いとき・証拠が食い違うときは「未実施」と決めつけない**。
//! 「証拠が無い」「食い違う」として人に渡す (ステージは書かない)。
//!
//! 実施の証拠 (どれか 1 つで「実施」。設定 `bpo_outcome_evidence` で変える):
//! 1. 同じ取引に、商談の日の商談メモ (deal_note) がある
//! 2. 同じ取引か同じ会社の取引が、商談の日以降に商談後のステージに入った
//! 3. Zoom の録画が、商談メモの結び付けで取引に付いた
//!
//! 環境の変数: `FLOW_WRITE_STAGES` (`off` 既定 / `button`)。`auto` は開けない。
//! 下書きは読むだけ。FS の取引のステージは動かさない。失注にしない。
//!
//! 2-0 の 2 段目（押すボタンの口）は、`would_write` を見て取引 1 件に 1 回だけ書く。
//! 書く直前に今の値を読み直し、下書きの `from` と違っていたら書かない。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::{json, Value};

use super::settings::SettingSpec;
use super::switch::Switch;
use super::*;
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::maekaku::{self, APPO_STAGE};
use crate::hubspot::HubSpotClient;

pub static DRAFTER: BpoOutcome = BpoOutcome;

pub struct BpoOutcome;

/// ステージの書き込み (button まで)
static WRITE_STAGES: Switch = Switch::button("FLOW_WRITE_STAGES");

/// BPO のパイプライン
const BPO_PIPELINE: &str = "753186575";
/// 移す先 (名前で `stage_rules.json` から ID に直す)
const DONE_LABEL: &str = "商談実施処理";
const NOT_DONE_LABEL: &str = "商談未実施処理";

/// 商談後のステージ (営業 KPI の `JISSHI` と同じ)
const AFTER_STAGES: [&str; 6] = [
    "52035887", "52035888", "52035889", "52035890", "52035891", "52017683",
];

/// 同じ会社の取引を読む上限
const MAX_COMPANY_DEALS: usize = 200;

static EVIDENCE: SettingSpec = SettingSpec {
    key: "bpo_outcome_evidence",
    label: "実施の証拠（使う種類と必要な数）",
    default: || json!({"note": true, "stage": true, "recording": true, "min": 1}),
    check: check_evidence,
};

fn check_evidence(v: &Value) -> Result<(), String> {
    let flag = |k: &str| v.get(k).and_then(Value::as_bool);
    if flag("note").is_none() || flag("stage").is_none() || flag("recording").is_none() {
        return Err("note・stage・recording は true か false にしてください".into());
    }
    match v.get("min").and_then(Value::as_u64) {
        Some(n) if (1..=3).contains(&n) => Ok(()),
        _ => Err("min は 1〜3 の整数にしてください".into()),
    }
}

/// 実施の証拠の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EvidenceKind {
    /// 商談の日の商談メモ
    Note,
    /// 商談の日以降に商談後のステージに入った
    Stage,
    /// 録画が商談メモの結び付けで取引に付いた
    Recording,
}

impl EvidenceKind {
    pub fn label(self) -> &'static str {
        match self {
            EvidenceKind::Note => "商談メモ",
            EvidenceKind::Stage => "商談後のステージ",
            EvidenceKind::Recording => "録画の結び付け",
        }
    }
}

/// 証拠 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    pub kind: EvidenceKind,
    /// 人に見せる文
    pub label: String,
    /// 日 (YYYY-MM-DD)
    pub at: Option<String>,
    /// 引用 (メモの見出し)
    pub quote: Option<String>,
}

/// どの証拠を使い、何種類そろえば「実施」とするか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceRule {
    pub note: bool,
    pub stage: bool,
    pub recording: bool,
    /// 必要な種類数 (1〜3)
    pub min: u32,
}

impl EvidenceRule {
    pub fn from_value(v: &Value) -> Self {
        let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(true);
        let min = v
            .get("min")
            .and_then(Value::as_u64)
            .filter(|n| (1..=3).contains(n))
            .unwrap_or(1) as u32;
        Self {
            note: flag("note"),
            stage: flag("stage"),
            recording: flag("recording"),
            min,
        }
    }

    fn uses(self, k: EvidenceKind) -> bool {
        match k {
            EvidenceKind::Note => self.note,
            EvidenceKind::Stage => self.stage,
            EvidenceKind::Recording => self.recording,
        }
    }
}

/// 証拠から決めたこと。
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// 実施の証拠がそろった
    Held { kinds: Vec<EvidenceKind> },
    /// 証拠が無い (「未実施」とは決めつけない)
    NoEvidence,
    /// 証拠が食い違う
    Conflict(Vec<String>),
}

/// 証拠と食い違いから決める (純粋)。食い違いが 1 つでもあれば、人に渡す
pub fn verdict(evidences: &[Evidence], conflicts: &[String], rule: EvidenceRule) -> Verdict {
    if !conflicts.is_empty() {
        return Verdict::Conflict(conflicts.to_vec());
    }
    let kinds: BTreeSet<EvidenceKind> = evidences
        .iter()
        .map(|e| e.kind)
        .filter(|k| rule.uses(*k))
        .collect();
    let kinds: Vec<EvidenceKind> = kinds.into_iter().collect();
    if kinds.len() as u32 >= rule.min {
        Verdict::Held { kinds }
    } else {
        Verdict::NoEvidence
    }
}

/// 商談メモ (deal_note が取引に書くメモ)。
#[derive(Debug, Clone, PartialEq)]
pub struct DealNote {
    pub id: String,
    /// 商談日時 (JST)
    pub at: Option<DateTime<FixedOffset>>,
    /// 録画から作ったメモか (`出所: Zoom録画`)
    pub from_recording: bool,
    /// 見出しの文
    pub headline: Option<String>,
}

/// メモの本文から「商談日時」の見出しを抜き出す
fn headline_of(body: &str) -> Option<String> {
    let i = body.find("商談日時")?;
    let rest = &body[i..];
    let end = rest.find(['<', '\n']).unwrap_or(rest.len());
    let text = rest[..end].trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// 見出しの「商談日時 YYYY-MM-DD HH:MM」を JST の日時に
fn headline_at(headline: &str) -> Option<DateTime<FixedOffset>> {
    let rest = headline.strip_prefix("商談日時")?.trim_start();
    let head: String = rest.chars().take(16).collect();
    if let Ok(dt) = NaiveDateTime::parse_from_str(&head, "%Y-%m-%d %H:%M") {
        return jst().from_local_datetime(&dt).single();
    }
    let day: String = rest.chars().take(10).collect();
    let d = NaiveDate::parse_from_str(&day, "%Y-%m-%d").ok()?;
    jst().from_local_datetime(&d.and_hms_opt(0, 0, 0)?).single()
}

/// メモ 1 件を商談メモとして読む。商談メモでなければ None
pub fn parse_note(id: &str, body: &str, timestamp: Option<&str>) -> Option<DealNote> {
    let headline = headline_of(body)?;
    let at = headline_at(&headline).or_else(|| timestamp.and_then(parse_hubspot_time));
    Some(DealNote {
        id: id.to_string(),
        at,
        from_recording: body.contains("出所: Zoom録画"),
        headline: Some(headline),
    })
}

fn text_of(props: &BTreeMap<String, Option<String>>, name: &str) -> String {
    props
        .get(name)
        .and_then(|v| v.as_deref())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn entered_day(props: &BTreeMap<String, Option<String>>, stage: &str) -> Option<NaiveDate> {
    props
        .get(&format!("hs_v2_date_entered_{stage}"))
        .and_then(|v| v.as_deref())
        .and_then(parse_hubspot_time)
        .map(|t| t.date_naive())
}

/// 名前からステージの ID と必須項目を引く (`stage_rules.json` が正本)
fn stage_by_label(label: &str) -> Option<(String, Vec<String>)> {
    let rules = crate::crm::stage_rules::rules();
    let r = rules.all().find(|r| {
        r.label.as_deref() == Some(label) && r.pipeline_id.as_deref() == Some(BPO_PIPELINE)
    })?;
    Some((r.stage_id.clone(), rules.required(&r.stage_id)))
}

async fn association_ids(
    hs: &HubSpotClient,
    from: &str,
    to: &str,
    ids: &[String],
) -> Result<BTreeMap<String, Vec<String>>, DraftError> {
    Ok(hs
        .batch_association_ids_complete(from, to, ids)
        .await?
        .into_iter()
        .collect())
}

fn field(
    label: &str,
    current: Option<String>,
    proposed: Option<String>,
    source: &str,
) -> FlowDraftField {
    FlowDraftField {
        label: label.into(),
        current,
        proposed,
        source: source.into(),
    }
}

impl Drafter for BpoOutcome {
    fn id(&self) -> &'static str {
        "bpo_outcome"
    }

    fn label(&self) -> &'static str {
        "BPO の取引の実施・未実施"
    }

    fn junctions(&self) -> &'static [&'static str] {
        &["J09"]
    }

    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&EVIDENCE]
    }

    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let hs = ctx.hubspot()?;
            let done_stage = stage_by_label(DONE_LABEL);
            let not_done_stage = stage_by_label(NOT_DONE_LABEL);

            // 読む項目: 取引の基本 + 商談後のステージに入った日 + 移る先の必須項目
            let mut prop_names: Vec<String> = vec![
                "dealname".into(),
                "pipeline".into(),
                "dealstage".into(),
                "hubspot_owner_id".into(),
                maekaku::DATE_PROPS[0].into(),
                maekaku::DATE_PROPS[1].into(),
            ];
            for s in AFTER_STAGES {
                prop_names.push(format!("hs_v2_date_entered_{s}"));
            }
            for stage in [&done_stage, &not_done_stage] {
                if let Some((_, required)) = stage {
                    prop_names.extend(required.iter().cloned());
                }
            }
            prop_names.sort();
            prop_names.dedup();
            let prop_refs: Vec<&str> = prop_names.iter().map(String::as_str).collect();

            let deal = hs.get_object("deals", &task.object_id, &prop_refs).await?;
            let props = &deal.properties;
            let mut warnings = Vec::new();
            let mut conflicts: Vec<String> = Vec::new();
            let mut evidences: Vec<Evidence> = Vec::new();

            if text_of(props, "dealstage") != APPO_STAGE {
                return Ok(vec![FlowDraft {
                    id: "stage".into(),
                    kind: FlowDraftKind::StageMove,
                    title: "対象外の取引".into(),
                    warnings: vec![format!(
                        "この取引は BPO のアポ日確定（{APPO_STAGE}）ではありません。ステージは書きません"
                    )],
                    ..Default::default()
                }]);
            }

            // 商談日が読めなければ判定しない (「未実施」にしない)
            let Some(meeting) = maekaku::meeting_date(props) else {
                return Ok(vec![FlowDraft {
                    id: "stage".into(),
                    kind: FlowDraftKind::StageMove,
                    title: "証拠が無い（人が確かめる）".into(),
                    warnings: vec![
                        "商談予定日が読めません（scheduled_business_meeting_date・bpo_23）。実施・未実施は決めません"
                            .to_string(),
                    ],
                    ..Default::default()
                }]);
            };

            // ---- 証拠 1・3: 商談メモと録画の結び付け ----
            let note_ids =
                association_ids(hs, "deals", "notes", std::slice::from_ref(&task.object_id))
                    .await?
                    .remove(&task.object_id)
                    .unwrap_or_default();
            if !note_ids.is_empty() {
                let notes = hs
                    .batch_read("notes", &note_ids, &["hs_note_body", "hs_timestamp"])
                    .await?;
                for r in &notes {
                    let body = text_of(&r.properties, "hs_note_body");
                    let Some(note) = parse_note(
                        &r.id,
                        &body,
                        r.properties.get("hs_timestamp").and_then(|v| v.as_deref()),
                    ) else {
                        continue;
                    };
                    let Some(day) = note.at.map(|t| t.date_naive()) else {
                        warnings.push(format!(
                            "メモ {} は商談日時が読めないため、証拠にしていません",
                            note.id
                        ));
                        continue;
                    };
                    if day != meeting {
                        warnings.push(format!(
                            "同じ取引に別の日（{day}）の商談メモがあります。この商談の証拠にはしていません"
                        ));
                        continue;
                    }
                    let at = Some(day.format("%Y-%m-%d").to_string());
                    evidences.push(Evidence {
                        kind: EvidenceKind::Note,
                        label: format!("同じ取引に商談の日（{day}）の商談メモがあります"),
                        at: at.clone(),
                        quote: note.headline.clone(),
                    });
                    if note.from_recording {
                        evidences.push(Evidence {
                            kind: EvidenceKind::Recording,
                            label: format!(
                                "Zoom の録画が、商談メモの結び付けで取引に付いています（{day}）"
                            ),
                            at,
                            quote: note.headline,
                        });
                    }
                }
            }

            // ---- 証拠 2: 商談後のステージ (この取引) ----
            for s in AFTER_STAGES {
                let Some(day) = entered_day(props, s) else {
                    continue;
                };
                if day >= meeting {
                    evidences.push(Evidence {
                        kind: EvidenceKind::Stage,
                        label: format!(
                            "この取引が商談の日以降（{day}）に商談後のステージへ入りました"
                        ),
                        at: Some(day.format("%Y-%m-%d").to_string()),
                        quote: None,
                    });
                } else {
                    conflicts.push(format!(
                        "この取引は、この商談日より前（{day}）に商談後のステージへ入ったことがあります。別の日の商談の記録かもしれないので確かめてください"
                    ));
                }
            }

            // ---- 証拠 2: 同じ会社の取引 ----
            let company_ids = association_ids(
                hs,
                "deals",
                "companies",
                std::slice::from_ref(&task.object_id),
            )
            .await?
            .remove(&task.object_id)
            .unwrap_or_default();
            if !company_ids.is_empty() {
                let mut other_ids: BTreeSet<String> =
                    association_ids(hs, "companies", "deals", &company_ids)
                        .await?
                        .into_values()
                        .flatten()
                        .filter(|id| id != &task.object_id)
                        .collect();
                if other_ids.len() > MAX_COMPANY_DEALS {
                    warnings.push(format!(
                        "同じ会社の取引が {} 件あるため、先頭 {MAX_COMPANY_DEALS} 件だけを見ました",
                        other_ids.len()
                    ));
                    other_ids = other_ids.into_iter().take(MAX_COMPANY_DEALS).collect();
                }
                if !other_ids.is_empty() {
                    let other_id_vec: Vec<String> = other_ids.into_iter().collect();
                    let others = hs.batch_read("deals", &other_id_vec, &prop_refs).await?;
                    for r in &others {
                        let other_meeting = maekaku::meeting_date(&r.properties);
                        let same_day = other_meeting.is_none() || other_meeting == Some(meeting);
                        for s in AFTER_STAGES {
                            let Some(day) = entered_day(&r.properties, s) else {
                                continue;
                            };
                            if day < meeting {
                                warnings.push(format!(
                                    "同じ会社の別の取引（{}）は、この商談日より前（{day}）に商談後のステージへ入っています",
                                    r.id
                                ));
                                continue;
                            }
                            if same_day {
                                evidences.push(Evidence {
                                    kind: EvidenceKind::Stage,
                                    label: format!(
                                        "同じ会社の別の取引（{}）が商談の日以降（{day}）に商談後のステージへ入りました",
                                        r.id
                                    ),
                                    at: Some(day.format("%Y-%m-%d").to_string()),
                                    quote: None,
                                });
                            } else {
                                conflicts.push(format!(
                                    "同じ会社の別の取引（{}）は商談日が {} で、この取引（{meeting}）とは別の日に {day} に商談後のステージへ入っています。どちらの商談の記録か確かめてください",
                                    r.id,
                                    other_meeting
                                        .map(|d| d.format("%Y-%m-%d").to_string())
                                        .unwrap_or_else(|| "?".into())
                                ));
                            }
                        }
                    }
                }
            }

            let rule = EvidenceRule::from_value(&ctx.setting(&EVIDENCE));
            let decided = verdict(&evidences, &conflicts, rule);
            let rule_text = format!(
                "実施の証拠（メモ: {}／ステージ: {}／録画: {}、{} 種類以上）",
                if rule.note { "使う" } else { "使わない" },
                if rule.stage { "使う" } else { "使わない" },
                if rule.recording {
                    "使う"
                } else {
                    "使わない"
                },
                rule.min
            );

            let mut fields = vec![
                field(
                    "判定",
                    None,
                    Some(match &decided {
                        Verdict::Held { .. } => "実施の証拠がそろった".to_string(),
                        Verdict::NoEvidence => "証拠が無い".to_string(),
                        Verdict::Conflict(_) => "証拠が食い違う".to_string(),
                    }),
                    &rule_text,
                ),
                field(
                    "商談日",
                    None,
                    Some(meeting.format("%Y-%m-%d").to_string()),
                    "取引の商談予定日",
                ),
                field(
                    "そろった証拠",
                    None,
                    Some(match &decided {
                        Verdict::Held { kinds } => kinds
                            .iter()
                            .map(|k| k.label())
                            .collect::<Vec<_>>()
                            .join("・"),
                        _ => "なし".to_string(),
                    }),
                    "取引・同じ会社の取引の記録",
                ),
            ];

            let mut sources = vec![FlowDraftSource {
                label: "取引（HubSpot）".into(),
                url: Some(task.hubspot_url.clone()),
                quote: None,
                at: None,
            }];
            sources.extend(evidences.iter().map(|e| FlowDraftSource {
                label: e.label.clone(),
                url: None,
                quote: e.quote.clone(),
                at: e.at.clone(),
            }));

            let (title, would_write, switch) = match &decided {
                Verdict::Held { .. } => match done_stage.clone() {
                    None => {
                        warnings.push(format!(
                            "「{DONE_LABEL}」がステージの定義（stage_rules.json）に見つかりません。ステージは書きません"
                        ));
                        (
                            "実施の証拠がそろった（ステージは書きません）".to_string(),
                            vec![],
                            None,
                        )
                    }
                    Some((stage_id, required)) => {
                        let missing: Vec<String> = required
                            .iter()
                            .filter(|p| text_of(props, p).is_empty())
                            .cloned()
                            .collect();
                        if !missing.is_empty() {
                            warnings.push(format!(
                                "「{DONE_LABEL}」の必須項目が空です（{}）。ステージは書きません。人が入れてから移してください",
                                missing.join("・")
                            ));
                            fields.push(field(
                                "移す先の必須項目",
                                Some("空".to_string()),
                                Some(missing.join("・")),
                                "stage_rules.json",
                            ));
                            (
                                "実施の証拠がそろった（必須項目が足りない）".to_string(),
                                vec![],
                                None,
                            )
                        } else {
                            fields.push(field(
                                "移す先",
                                Some(text_of(props, "dealstage")),
                                Some(DONE_LABEL.to_string()),
                                "stage_rules.json（名前で ID に直す）",
                            ));
                            (
                                format!("「{DONE_LABEL}」へ移す案"),
                                vec![WouldWrite {
                                    label: "ステージ".into(),
                                    object: "deals".into(),
                                    id: task.object_id.clone(),
                                    property: "dealstage".into(),
                                    from: Some(text_of(props, "dealstage")),
                                    to: stage_id,
                                    from_text: Some("アポ日確定".into()),
                                    to_text: Some(DONE_LABEL.into()),
                                    pipeline_id: Some(BPO_PIPELINE.into()),
                                }],
                                Some(WRITE_STAGES.read()),
                            )
                        }
                    }
                },
                Verdict::NoEvidence => {
                    warnings.push(
                        "録画もメモも見つかりません。商談が別の日に動いたかを確かめてください"
                            .to_string(),
                    );
                    warnings.push(
                        "証拠が無いため「未実施」とは決めつけていません。ステージは書きません"
                            .to_string(),
                    );
                    if let Some((_, required)) = &not_done_stage {
                        warnings.push(format!(
                            "人が「{NOT_DONE_LABEL}」へ移す場合、次の項目が要ります: {}",
                            required.join("・")
                        ));
                    }
                    ("証拠が無い（人が確かめる）".to_string(), vec![], None)
                }
                Verdict::Conflict(list) => {
                    warnings.extend(list.iter().cloned());
                    warnings.push(
                        "証拠が食い違うため「実施」とも「未実施」とも決めません。ステージは書きません"
                            .to_string(),
                    );
                    if let Some((_, required)) = &not_done_stage {
                        warnings.push(format!(
                            "人が「{NOT_DONE_LABEL}」へ移す場合、次の項目が要ります: {}",
                            required.join("・")
                        ));
                    }
                    ("証拠が食い違う（人が確かめる）".to_string(), vec![], None)
                }
            };

            Ok(vec![FlowDraft {
                id: "stage".into(),
                kind: FlowDraftKind::StageMove,
                title,
                fields,
                warnings,
                would_write,
                switch,
                sources,
                ..Default::default()
            }])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::drafts::switch::FlowSwitchMode;
    use crate::flow::{AssigneeSource, FlowObjectType};
    use crate::hubspot::ClientOptions;
    use axum::{extract::Request, http::StatusCode, Router};
    use std::sync::Mutex;
    use std::time::Duration;

    const DEAL_ID: &str = "200";
    const COMPANY_ID: &str = "801";

    type Responder = Arc<dyn Fn(&str, &str, &Value) -> Value + Send + Sync>;

    async fn spawn_fake(responder: Responder) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let seen_in = seen.clone();
        let app = Router::new().fallback(move |req: Request| {
            let responder = responder.clone();
            let seen = seen_in.clone();
            async move {
                let (parts, body) = req.into_parts();
                let bytes = axum::body::to_bytes(body, 4 * 1024 * 1024)
                    .await
                    .unwrap_or_default();
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                {
                    let mut guard = seen.lock().unwrap();
                    guard.push((parts.method.to_string(), parts.uri.path().to_string()));
                }
                let out = responder(&parts.method.to_string(), parts.uri.path(), &v);
                (StatusCode::OK, axum::Json(out))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), seen)
    }

    fn client(base: &str) -> Arc<HubSpotClient> {
        Arc::new(
            HubSpotClient::new(
                "test-token".into(),
                base,
                ClientOptions {
                    timeout: Duration::from_millis(500),
                    max_retries: 0,
                    retry_base_delay: Duration::from_millis(10),
                    search_min_interval: Duration::from_millis(1),
                    rate_limited_min_wait: Duration::from_millis(10),
                },
            )
            .unwrap(),
        )
    }

    fn task() -> FlowTask {
        FlowTask {
            key: "J09:200:2026-12-17T00:00:00+09:00".into(),
            junction: "J09".into(),
            junction_label: "BPO の取引を商談の後の処理へ".into(),
            step_from: "商談日が来た".into(),
            action: "BPO の取引を「商談実施処理」か「商談未実施処理」へ移す".into(),
            assignee_email: None,
            assignee_name: None,
            assignee_missing: false,
            assignee_source: AssigneeSource::DealField,
            has_draft: true,
            object_type: FlowObjectType::Deal,
            object_id: DEAL_ID.into(),
            title: "架空取引".into(),
            started_at: "2026-12-17T00:00:00+09:00".into(),
            due_on: "2026-12-18".into(),
            overdue_days: 0,
            count: None,
            can_mark_done: false,
            hubspot_url: format!("https://app.hubspot.com/contacts/1/record/0-3/{DEAL_ID}"),
            app_url: Some("/app/crm".into()),
        }
    }

    /// 「商談実施処理」の必須項目がそろった取引
    fn deal(extra: &[(&str, &str)]) -> Value {
        let mut props = serde_json::Map::new();
        props.insert("dealname".into(), json!("架空取引"));
        props.insert("pipeline".into(), json!(BPO_PIPELINE));
        props.insert("dealstage".into(), json!(APPO_STAGE));
        props.insert("hubspot_owner_id".into(), json!("1"));
        props.insert(
            "scheduled_business_meeting_date".into(),
            json!("2026-12-16"),
        );
        props.insert("bpo_23".into(), json!(""));
        props.insert("bposhoudanjisshikekka".into(), json!("実施"));
        props.insert("apoyoukenwomitashiteimashitaka".into(), json!("はい"));
        props.insert("shoudanfb".into(), json!("なし"));
        for (k, v) in extra {
            props.insert((*k).to_string(), json!(v));
        }
        json!({ "id": DEAL_ID, "properties": Value::Object(props) })
    }

    fn note(id: &str, when: &str, recording: bool) -> Value {
        let src = if recording {
            format!("<p>出所: Zoom録画 {when}（uuid abcdef123456…）</p>")
        } else {
            String::new()
        };
        json!({
            "id": id,
            "properties": {
                "hs_note_body": format!("<p><b>商談日時 {when}／60分／Zoom主催 担当一号／顧客 架空</b></p>{src}"),
                "hs_timestamp": "2026-12-16T05:00:00.000Z"
            }
        })
    }

    fn no_assoc(from: &str) -> Value {
        json!({
            "results": [],
            "errors": [{
                "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                "context": {"fromObjectId": [from]}
            }]
        })
    }

    fn assoc(from: &str, to: &[&str]) -> Value {
        json!({
            "results": [{
                "from": {"id": from},
                "to": to.iter().map(|t| json!({"toObjectId": t})).collect::<Vec<_>>()
            }]
        })
    }

    struct World {
        deal: Value,
        notes: Vec<Value>,
        /// 取引に付いた会社 (空なら関連なし)
        companies: Vec<String>,
        /// 会社のほかの取引 (空なら関連なし)
        other_deals: Vec<Value>,
    }

    fn responder(w: World) -> Responder {
        let w = Arc::new(w);
        Arc::new(move |method: &str, path: &str, _b: &Value| {
            let w = w.clone();
            match (method, path) {
                ("GET", p) if p == format!("/crm/v3/objects/deals/{DEAL_ID}") => w.deal.clone(),
                ("POST", "/crm/v4/associations/deals/notes/batch/read") => {
                    if w.notes.is_empty() {
                        no_assoc(DEAL_ID)
                    } else {
                        let ids: Vec<&str> =
                            w.notes.iter().map(|n| n["id"].as_str().unwrap()).collect();
                        assoc(DEAL_ID, &ids)
                    }
                }
                ("POST", "/crm/v3/objects/notes/batch/read") => {
                    json!({ "results": w.notes.clone() })
                }
                ("POST", "/crm/v4/associations/deals/companies/batch/read") => {
                    if w.companies.is_empty() {
                        no_assoc(DEAL_ID)
                    } else {
                        let ids: Vec<&str> = w.companies.iter().map(String::as_str).collect();
                        assoc(DEAL_ID, &ids)
                    }
                }
                ("POST", "/crm/v4/associations/companies/deals/batch/read") => {
                    if w.other_deals.is_empty() {
                        no_assoc(COMPANY_ID)
                    } else {
                        let ids: Vec<&str> = w
                            .other_deals
                            .iter()
                            .map(|d| d["id"].as_str().unwrap())
                            .collect();
                        assoc(COMPANY_ID, &ids)
                    }
                }
                ("POST", "/crm/v3/objects/deals/batch/read") => {
                    json!({ "results": w.other_deals.clone() })
                }
                _ => json!({ "results": [] }),
            }
        })
    }

    fn world(deal: Value) -> World {
        World {
            deal,
            notes: vec![],
            companies: vec![],
            other_deals: vec![],
        }
    }

    fn no_writes(seen: &Arc<Mutex<Vec<(String, String)>>>) {
        let calls = seen.lock().unwrap();
        for (method, path) in calls.iter() {
            assert_ne!(method, "PATCH", "書き込んではいけません: {path}");
            if method == "POST" {
                assert!(path.ends_with("/batch/read"), "読む以外の POST: {path}");
            }
        }
    }

    async fn build(w: World) -> (Vec<FlowDraft>, Arc<Mutex<Vec<(String, String)>>>) {
        let (base, seen) = spawn_fake(responder(w)).await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        (drafts, seen)
    }

    #[tokio::test]
    async fn 証拠が無ければ未実施と決めつけない() {
        let (drafts, seen) = build(world(deal(&[]))).await;
        assert_eq!(drafts.len(), 1);
        let d = &drafts[0];
        assert_eq!(d.title, "証拠が無い（人が確かめる）");
        assert!(d.would_write.is_empty(), "ステージを書かない");
        assert!(d.switch.is_none(), "押す所を作らない");
        assert_eq!(d.fields[0].proposed.as_deref(), Some("証拠が無い"));
        assert!(d
            .warnings
            .iter()
            .any(|w| w
                .contains("録画もメモも見つかりません。商談が別の日に動いたかを確かめてください")));
        assert!(d
            .warnings
            .iter()
            .any(|w| w.contains("「未実施」とは決めつけていません")));
        // 人が移す場合に要る項目を出す
        assert!(d
            .warnings
            .iter()
            .any(|w| w.contains("shoudanmijisshiriyuu")));
        no_writes(&seen);
    }

    #[tokio::test]
    async fn 商談の日の商談メモと録画があれば実施処理へ移す案を出す() {
        let mut w = world(deal(&[]));
        w.notes = vec![note("301", "2026-12-16 14:00", true)];
        let (drafts, seen) = build(w).await;
        let d = &drafts[0];
        assert_eq!(d.title, "「商談実施処理」へ移す案");
        assert_eq!(d.would_write.len(), 1);
        let ww = &d.would_write[0];
        assert_eq!(ww.object, "deals");
        assert_eq!(ww.id, DEAL_ID);
        assert_eq!(ww.property, "dealstage");
        assert_eq!(ww.from.as_deref(), Some(APPO_STAGE));
        assert_eq!(ww.to, "1325086466");
        assert_eq!(ww.to_text.as_deref(), Some("商談実施処理"));
        assert_eq!(ww.pipeline_id.as_deref(), Some(BPO_PIPELINE));
        let sw = d.switch.as_ref().unwrap();
        assert_eq!(sw.name, "FLOW_WRITE_STAGES");
        assert_eq!(sw.mode, FlowSwitchMode::Off);
        assert_eq!(
            d.fields[2].proposed.as_deref(),
            Some("商談メモ・録画の結び付け")
        );
        assert!(d.sources.iter().any(|s| s.label.contains("商談メモ")));
        no_writes(&seen);
    }

    #[tokio::test]
    async fn この取引が商談の日以降に商談後のステージへ入っていれば実施() {
        let (drafts, seen) = build(world(deal(&[(
            "hs_v2_date_entered_52035887",
            "2026-12-16",
        )])))
        .await;
        let d = &drafts[0];
        assert_eq!(d.would_write.len(), 1);
        assert_eq!(d.would_write[0].to, "1325086466");
        assert_eq!(d.fields[2].proposed.as_deref(), Some("商談後のステージ"));
        no_writes(&seen);
    }

    #[tokio::test]
    async fn 必須項目が空ならステージを書かない() {
        let mut d = deal(&[("hs_v2_date_entered_52035887", "2026-12-16")]);
        d["properties"]["shoudanfb"] = json!("");
        let (drafts, seen) = build(world(d)).await;
        let draft = &drafts[0];
        assert_eq!(draft.title, "実施の証拠がそろった（必須項目が足りない）");
        assert!(draft.would_write.is_empty());
        assert!(draft.switch.is_none());
        assert!(draft
            .warnings
            .iter()
            .any(|w| w.contains("必須項目が空です（shoudanfb）")));
        no_writes(&seen);
    }

    #[tokio::test]
    async fn 同じ会社の別の日の取引の記録は食い違いとして人に渡す() {
        let mut w = world(deal(&[]));
        w.companies = vec![COMPANY_ID.to_string()];
        w.other_deals = vec![json!({
            "id": "210",
            "properties": {
                "dealname": "同じ会社の別の取引",
                "pipeline": "21724969",
                "dealstage": "52035887",
                "scheduled_business_meeting_date": "2026-12-10",
                "hs_v2_date_entered_52035887": "2026-12-16"
            }
        })];
        let (drafts, seen) = build(w).await;
        let d = &drafts[0];
        assert_eq!(d.title, "証拠が食い違う（人が確かめる）");
        assert!(d.would_write.is_empty());
        assert!(d.switch.is_none());
        assert_eq!(d.fields[0].proposed.as_deref(), Some("証拠が食い違う"));
        assert!(d
            .warnings
            .iter()
            .any(|w| w.contains("どちらの商談の記録か確かめてください")));
        assert!(d
            .warnings
            .iter()
            .any(|w| w.contains("「実施」とも「未実施」とも決めません")));
        no_writes(&seen);
    }

    #[tokio::test]
    async fn 同じ会社の同じ日の取引なら証拠になる() {
        let mut w = world(deal(&[]));
        w.companies = vec![COMPANY_ID.to_string()];
        w.other_deals = vec![json!({
            "id": "211",
            "properties": {
                "dealname": "同じ会社の別の取引",
                "pipeline": "21724969",
                "dealstage": "52035887",
                "scheduled_business_meeting_date": "2026-12-16",
                "hs_v2_date_entered_52035887": "2026-12-16"
            }
        })];
        let (drafts, seen) = build(w).await;
        assert_eq!(drafts[0].would_write.len(), 1);
        no_writes(&seen);
    }

    #[tokio::test]
    async fn この取引が商談日より前に商談後のステージへ入っていれば食い違い() {
        let (drafts, seen) = build(world(deal(&[(
            "hs_v2_date_entered_52035887",
            "2026-12-01",
        )])))
        .await;
        let d = &drafts[0];
        assert_eq!(d.title, "証拠が食い違う（人が確かめる）");
        assert!(d.would_write.is_empty());
        assert!(d
            .warnings
            .iter()
            .any(|w| w.contains("別の日の商談の記録かもしれない")));
        no_writes(&seen);
    }

    #[tokio::test]
    async fn 商談日が読めなければ判定しない() {
        let mut d = deal(&[]);
        d["properties"]["scheduled_business_meeting_date"] = json!("");
        d["properties"]["bpo_23"] = json!("いつか");
        let (drafts, _seen) = build(world(d)).await;
        assert_eq!(drafts[0].title, "証拠が無い（人が確かめる）");
        assert!(drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("商談予定日が読めません")));
        assert!(drafts[0].would_write.is_empty());
    }

    #[tokio::test]
    async fn bpoのアポ日確定でなければ何も書かない() {
        let mut d = deal(&[]);
        d["properties"]["dealstage"] = json!("52035886");
        let (drafts, _seen) = build(world(d)).await;
        assert_eq!(drafts[0].title, "対象外の取引");
        assert!(drafts[0].would_write.is_empty());
    }

    #[test]
    fn 証拠の種類と数で決める_食い違いは人に渡す() {
        let ev = |kind| Evidence {
            kind,
            label: "証拠".into(),
            at: None,
            quote: None,
        };
        let all = EvidenceRule {
            note: true,
            stage: true,
            recording: true,
            min: 1,
        };
        assert_eq!(
            verdict(&[ev(EvidenceKind::Note)], &[], all),
            Verdict::Held {
                kinds: vec![EvidenceKind::Note]
            }
        );
        // 同じ種類は 1 種類と数える
        assert_eq!(
            verdict(
                &[ev(EvidenceKind::Stage), ev(EvidenceKind::Stage)],
                &[],
                EvidenceRule { min: 2, ..all }
            ),
            Verdict::NoEvidence
        );
        assert!(matches!(
            verdict(
                &[ev(EvidenceKind::Note), ev(EvidenceKind::Stage)],
                &[],
                EvidenceRule { min: 2, ..all }
            ),
            Verdict::Held { .. }
        ));
        // 使わない種類は数えない
        assert_eq!(
            verdict(
                &[ev(EvidenceKind::Note)],
                &[],
                EvidenceRule { note: false, ..all }
            ),
            Verdict::NoEvidence
        );
        // 食い違いが 1 つでもあれば、証拠がそろっていても人に渡す
        assert!(matches!(
            verdict(
                &[ev(EvidenceKind::Note), ev(EvidenceKind::Stage)],
                &["食い違い".to_string()],
                all
            ),
            Verdict::Conflict(_)
        ));
    }

    #[test]
    fn 設定の形を検査する() {
        assert!(check_evidence(
            &json!({"note": true, "stage": true, "recording": false, "min": 2})
        )
        .is_ok());
        assert!(
            check_evidence(&json!({"note": true, "stage": true, "recording": true, "min": 0}))
                .is_err()
        );
        assert!(
            check_evidence(&json!({"note": true, "stage": true, "recording": true, "min": 4}))
                .is_err()
        );
        assert!(check_evidence(&json!({"note": "yes"})).is_err());
    }

    #[test]
    fn 商談メモの見出しと出所を読む() {
        let body = "<p><b>商談日時 2026-12-16 14:00／60分／Zoom主催 担当一号／顧客 架空</b></p><p>出所: Zoom録画 2026-12-16 14:00（uuid abcdef123456…）</p>";
        let n = parse_note("301", body, None).unwrap();
        assert_eq!(
            n.at.unwrap().date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()
        );
        assert!(n.from_recording);
        assert_eq!(
            n.headline.as_deref(),
            Some("商談日時 2026-12-16 14:00／60分／Zoom主催 担当一号／顧客 架空")
        );

        // 商談メモでないメモは読まない
        assert!(parse_note("302", "<p>ただのメモ</p>", None).is_none());

        // 見出しに日時が無ければメモの時刻を使う
        let n = parse_note(
            "303",
            "<p>商談日時 未定</p>",
            Some("2026-12-16T05:00:00.000Z"),
        )
        .unwrap();
        assert_eq!(
            n.at.unwrap().date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()
        );
        assert!(!n.from_recording);
    }

    #[test]
    fn ステージは名前で定義から引く() {
        let (id, required) = stage_by_label(DONE_LABEL).expect("商談実施処理");
        assert_eq!(id, "1325086466");
        assert!(required.contains(&"bposhoudanjisshikekka".to_string()));
        let (id, required) = stage_by_label(NOT_DONE_LABEL).expect("商談未実施処理");
        assert_eq!(id, "1330563334");
        assert!(required.contains(&"shoudanmijisshiriyuu".to_string()));
        assert!(stage_by_label("存在しないステージ").is_none());
    }
}
