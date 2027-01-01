//! 2-4 BPO の取引を「商談実施処理」「商談未実施処理」へ移す案 (J09)。
//!
//! 商談の翌営業日に BPO のアポ日確定のまま残っている取引について、商談が実施されたかを記録から読み、
//! 移す先と根拠を示す。**証拠が無いときは「未実施」と決めつけない**。「証拠が無い」として人に渡す
//! (ステージは書かない)。
//!
//! 実施の証拠は、**この取引に付いた商談メモ (録画から作ったものを含む) だけ** (D63)。
//! この取引が商談の日以降に商談後のステージへ入ったこと・同じ会社の別の取引の記録は「参考」として見せるだけで、
//! 実施とは判定しない。別の取引は、商談予定日がこの取引と同じときだけ出す (予定日が空なら出さない)。
//!
//! 証拠が無いときは、下書きを 2 つに分ける。1 つ目は「証拠が無い」とだけ出す。2 つ目 (`not_held`) は、
//! **商談が無かったと人が分かったときだけ**押す「商談未実施処理」への案で、次回架電日の案を一緒に書く。
//! 商談後のステージ・別の日の商談メモなど、商談があったかもしれない記録があるとき、記録を全部は読めなかったとき、
//! 商談予定日が今日以降のときは、2 つ目は作らない。
//!
//! 移すボタンを出すのは、移す先のステージの必須の項目がそろったときだけ (D62)。足りなければ、項目の名前と
//! HubSpot の取引へのリンクを出す。押せるのは取引の担当か管理者だけ (CRM の書き込みの決まり)。
//!
//! 環境の変数: `FLOW_WRITE_STAGES` (`off` 既定 / `button`)。`auto` は開けない。
//! 下書きは読むだけ。FS の取引のステージは動かさない。失注にしない。
//!
//! 2-0 の 2 段目（押すボタンの口）は、`would_write` を見て取引 1 件に 1 回だけ書く。
//! 書く直前に今の値を読み直し、下書きの `from` と違っていたら書かない。

use std::collections::BTreeMap;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};

use super::switch::Switch;
use super::*;
use crate::crm::stage_rules::property_label;
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::maekaku::{self, APPO_STAGE};
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::RecordType;

pub static DRAFTER: BpoOutcome = BpoOutcome;

pub struct BpoOutcome;

/// ステージの書き込み (button まで)
static WRITE_STAGES: Switch = Switch::button("FLOW_WRITE_STAGES");

/// BPO のパイプライン
const BPO_PIPELINE: &str = "753186575";
/// 移す先 (名前で `stage_rules.json` から ID に直す)
const DONE_LABEL: &str = "商談実施処理";
const NOT_DONE_LABEL: &str = "商談未実施処理";

/// 次回架電日 (BPO の架電一覧は、この日が今日以前の「商談未実施処理」を出す)
const NEXT_CALL: &str = "bpo_13";

/// 商談後のステージ (営業 KPI の `JISSHI` と同じ)
const AFTER_STAGES: [&str; 6] = [
    "52035887", "52035888", "52035889", "52035890", "52035891", "52017683",
];

/// 同じ会社の取引を読む上限
const MAX_COMPANY_DEALS: usize = 200;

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

/// メモ 1 件を商談メモとして読む。商談メモでなければ None。
/// 人が商談の前に「商談日時 …」と書いたメモ (アポの引き継ぎなど) は、実施の証拠にならないので読まない
pub fn parse_note(id: &str, body: &str, timestamp: Option<&str>) -> Option<DealNote> {
    let headline = headline_of(body)?;
    let from_recording = body.contains("出所: Zoom録画");
    if !from_recording && !headline.contains("Zoom主催") {
        return None;
    }
    let at = headline_at(&headline).or_else(|| timestamp.and_then(parse_hubspot_time));
    Some(DealNote {
        id: id.to_string(),
        at,
        from_recording,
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

/// 商談の日以降に商談後のステージへ入った日 (一番早いもの)
fn after_stage_day(
    props: &BTreeMap<String, Option<String>>,
    meeting: NaiveDate,
) -> Option<NaiveDate> {
    AFTER_STAGES
        .iter()
        .filter_map(|s| entered_day(props, s))
        .filter(|d| *d >= meeting)
        .min()
}

/// 名前からステージの ID と必須項目を引く (`stage_rules.json` が正本)
fn stage_by_label(label: &str) -> Option<(String, Vec<String>)> {
    let rules = crate::crm::stage_rules::rules();
    let r = rules.all().find(|r| {
        r.label.as_deref() == Some(label) && r.pipeline_id.as_deref() == Some(BPO_PIPELINE)
    })?;
    Some((r.stage_id.clone(), rules.required(&r.stage_id)))
}

/// 「商談未実施処理」へ移す案 (商談が無かったと人が分かったときだけ押す)。
/// 必須の項目が足りなければ、書く値は出さず、項目の名前とリンクだけを出す
fn not_held_draft(
    task: &FlowTask,
    props: &BTreeMap<String, Option<String>>,
    stage: Option<(String, Vec<String>)>,
    today: NaiveDate,
    who: String,
) -> FlowDraft {
    let mut d = FlowDraft {
        id: "not_held".into(),
        kind: FlowDraftKind::StageMove,
        title: format!("商談が無かったと分かったとき：「{NOT_DONE_LABEL}」へ移す案"),
        warnings: vec![
            "商談が無かったことを、出る予定だった人か先方に確かめてから押してください。記録からは決めていません"
                .to_string(),
        ],
        sources: vec![FlowDraftSource {
            label: "取引（HubSpot）".into(),
            url: Some(task.hubspot_url.clone()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let Some((stage_id, required)) = stage else {
        d.warnings.push(format!(
            "「{NOT_DONE_LABEL}」がステージの一覧に見つかりません。管理者に知らせてください。ステージは書きません"
        ));
        return d;
    };

    // 次回架電日: 空か過ぎた日なら翌営業日の案。今日以降の日が入っていれば、人が決めた日なので変えない
    let raw = props.get(NEXT_CALL).cloned().flatten();
    let text = raw.as_deref().unwrap_or("").trim().to_string();
    let current = parse_hubspot_time(&text).map(|t| t.date_naive());
    let next = super::cs_assigned::calendar(&[]).add(today + chrono::Duration::days(1), 0);
    let unreadable = !text.is_empty() && current.is_none();
    let propose = !unreadable && current.is_none_or(|c| c < today);
    d.fields.push(field(
        "次回架電日",
        current.map(|c| c.to_string()),
        propose.then(|| next.to_string()),
        if propose {
            "次の営業日。別の日にするときは、移した後に取引で直してください"
        } else if unreadable {
            "入っている日が読めないので変えません"
        } else {
            "今日以降の日が入っているので変えません"
        },
    ));
    if unreadable {
        d.warnings
            .push("次回架電日が読めません。HubSpot の取引で確かめてください".to_string());
    }

    let missing: Vec<String> = required
        .into_iter()
        .filter(|p| text_of(props, p).is_empty() && !(p == NEXT_CALL && propose))
        .collect();
    if !missing.is_empty() {
        d.warnings.push(format!(
            "「{NOT_DONE_LABEL}」へ移すのに要る項目が空です: {}。HubSpot の取引で入れると、作り直したときに移すボタンが出ます",
            labels(&missing)
        ));
        for m in &missing {
            d.fields.push(field(
                property_label(m).unwrap_or(m),
                None,
                Some("（空。HubSpot で入れてください）".to_string()),
                "「商談未実施処理」へ移すのに要る項目",
            ));
        }
        return d;
    }
    d.fields.push(field(
        "ステージを移せる人",
        None,
        Some(who),
        "HubSpot への書き込みの決まり（取引の担当か管理者だけ）",
    ));
    d.would_write.push(WouldWrite {
        label: "ステージ".into(),
        object: "deals".into(),
        id: task.object_id.clone(),
        property: "dealstage".into(),
        from: Some(text_of(props, "dealstage")),
        to: stage_id,
        from_text: Some("アポ日確定".into()),
        to_text: Some(NOT_DONE_LABEL.into()),
        pipeline_id: Some(BPO_PIPELINE.into()),
    });
    if propose {
        d.would_write.push(WouldWrite {
            label: "次回架電日".into(),
            object: "deals".into(),
            id: task.object_id.clone(),
            property: NEXT_CALL.into(),
            from: raw,
            to: next.to_string(),
            from_text: current.map(|c| c.to_string()),
            to_text: Some(next.to_string()),
            pipeline_id: None,
        });
    }
    d.switch = Some(WRITE_STAGES.read());
    d
}

/// 項目の内部名の並びを、画面に出す名前にする
fn labels(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("「{}」", property_label(n).unwrap_or(n)))
        .collect()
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
                NEXT_CALL.into(),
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

            let ids = std::slice::from_ref(&task.object_id);
            let deal = hs.get_object("deals", &task.object_id, &prop_refs).await?;
            let props = &deal.properties;
            let mut warnings = Vec::new();
            // 実施の証拠と、参考 (判定には使わない)
            let mut evidences: Vec<FlowDraftSource> = Vec::new();
            let mut hints: Vec<FlowDraftSource> = Vec::new();
            // 商談があったかもしれない記録 (別の日・日時の読めない商談メモ)
            let mut maybe_held = false;
            // 一部しか読めなかった記録がある (「証拠が無い」とは言い切れない)
            let mut incomplete = false;

            if text_of(props, "dealstage") != APPO_STAGE {
                return Ok(vec![FlowDraft {
                    id: "stage".into(),
                    kind: FlowDraftKind::StageMove,
                    title: "対象外の取引".into(),
                    warnings: vec![
                        "この取引は BPO のアポ日確定にありません。ステージは書きません".to_string(),
                    ],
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
                        "商談予定日が読めません。HubSpot の取引の商談予定日を確かめてください。実施・未実施は決めません"
                            .to_string(),
                    ],
                    ..Default::default()
                }]);
            };

            // ---- 証拠: この取引に付いた商談メモ (録画から作ったものを含む) ----
            let note_ids = hs
                .batch_association_ids_complete("deals", "notes", ids)
                .await?
                .remove(&task.object_id)
                .unwrap_or_default();
            if !note_ids.is_empty() {
                let notes = hs
                    .batch_read("notes", &note_ids, &["hs_note_body", "hs_timestamp"])
                    .await?;
                // batch read は見つからない ID を黙って落とす
                if notes.len() < note_ids.len() {
                    incomplete = true;
                    warnings.push(format!(
                        "この取引のメモ {} 件のうち {} 件を読めませんでした",
                        note_ids.len(),
                        note_ids.len() - notes.len()
                    ));
                }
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
                        maybe_held = true;
                        warnings.push(
                            "商談日時が読めない商談メモが 1 件あります。証拠にしていません"
                                .to_string(),
                        );
                        continue;
                    };
                    if day != meeting {
                        // 商談予定日より前のメモは、前の商談の記録
                        maybe_held |= day > meeting;
                        warnings.push(format!(
                            "この取引に別の日（{day}）の商談メモがあります。商談が別の日に動いたかを確かめてください。この商談の証拠にはしていません"
                        ));
                        continue;
                    }
                    evidences.push(FlowDraftSource {
                        label: if note.from_recording {
                            format!("この取引に付いた、商談の日（{day}）の録画と商談メモ")
                        } else {
                            format!("この取引に付いた、商談の日（{day}）の商談メモ")
                        },
                        quote: note.headline,
                        at: Some(day.to_string()),
                        ..Default::default()
                    });
                }
            }

            // ---- 参考 1: この取引の商談後のステージ ----
            if let Some(day) = after_stage_day(props, meeting) {
                hints.push(FlowDraftSource {
                    label: format!(
                        "参考：この取引は、商談の日以降（{day}）に商談後のステージへ入っています"
                    ),
                    at: Some(day.to_string()),
                    ..Default::default()
                });
            }

            // ---- 参考 2: 同じ会社の、商談予定日が同じ別の取引 ----
            let company_ids = hs
                .batch_association_ids_complete("deals", "companies", ids)
                .await?
                .remove(&task.object_id)
                .unwrap_or_default();
            if !company_ids.is_empty() {
                let mut others: Vec<String> = hs
                    .batch_association_ids_complete("companies", "deals", &company_ids)
                    .await?
                    .into_values()
                    .flatten()
                    .filter(|id| id != &task.object_id)
                    .collect();
                others.sort();
                others.dedup();
                if others.len() > MAX_COMPANY_DEALS {
                    incomplete = true;
                    warnings.push(format!(
                        "同じ会社の取引が {} 件あるため、{MAX_COMPANY_DEALS} 件だけを見ました",
                        others.len()
                    ));
                    others.truncate(MAX_COMPANY_DEALS);
                }
                let read = hs.batch_read("deals", &others, &prop_refs).await?;
                if read.len() < others.len() {
                    incomplete = true;
                    warnings.push(format!(
                        "同じ会社の取引 {} 件のうち {} 件を読めませんでした",
                        others.len(),
                        others.len() - read.len()
                    ));
                }
                for r in &read {
                    if maekaku::meeting_date(&r.properties) != Some(meeting) {
                        continue;
                    }
                    let Some(day) = after_stage_day(&r.properties, meeting) else {
                        continue;
                    };
                    hints.push(FlowDraftSource {
                        label: format!(
                            "参考：同じ会社の、商談予定日が同じ別の取引「{}」が、{day} に商談後のステージへ入っています",
                            text_of(&r.properties, "dealname")
                        ),
                        url: Some(record_url(&hubspot_portal_id(), RecordType::Deal, &r.id)),
                        at: Some(day.to_string()),
..Default::default()
});
                }
            }
            if !hints.is_empty() {
                warnings.push(
                    "根拠の「参考」は、実施の判定に使っていません。別の商談の記録かもしれないので確かめてください"
                        .to_string(),
                );
            }

            let held = !evidences.is_empty();
            maybe_held |= !hints.is_empty();
            let today = ctx.now.date_naive();
            // 行が出た後に、商談予定日を先の日へ動かした取引
            let ahead = meeting >= today;
            let mut fields = vec![
                field(
                    "判定",
                    None,
                    Some(
                        if held {
                            "実施の証拠がある"
                        } else {
                            "証拠が無い"
                        }
                        .to_string(),
                    ),
                    "この取引に付いた、商談の日の商談メモか録画",
                ),
                field(
                    "商談日",
                    None,
                    Some(meeting.to_string()),
                    "取引の商談予定日",
                ),
            ];
            let mut sources = vec![FlowDraftSource {
                label: "取引（HubSpot）".into(),
                url: Some(task.hubspot_url.clone()),
                ..Default::default()
            }];
            sources.extend(evidences);
            sources.extend(hints);

            let mut would_write = vec![];
            let mut switch = None;
            let title = if !held && ahead {
                warnings.push(format!(
                    "商談はまだこれからです（商談予定日 {meeting}）。ステージは書きません"
                ));
                "商談はまだこれからです".to_string()
            } else if !held {
                warnings.push(
                    "この取引に、商談の日の録画もメモも見つかりません。商談が別の日に動いたかを確かめてください"
                        .to_string(),
                );
                warnings.push(
                    "証拠が無いため「未実施」とは決めつけていません。ステージは書きません"
                        .to_string(),
                );
                if maybe_held {
                    warnings.push(format!(
                        "商談があったかもしれない記録があるため、「{NOT_DONE_LABEL}」へ移す案は出していません"
                    ));
                } else if incomplete {
                    warnings.push(format!(
                        "記録を全部は読めなかったため、「{NOT_DONE_LABEL}」へ移す案は出していません"
                    ));
                }
                "証拠が無い（人が確かめる）".to_string()
            } else if let Some((stage_id, required)) = done_stage {
                let missing: Vec<String> = required
                    .into_iter()
                    .filter(|p| text_of(props, p).is_empty())
                    .collect();
                if !missing.is_empty() {
                    warnings.push(format!(
                        "「{DONE_LABEL}」へ移すのに要る項目が空です: {}。HubSpot の取引で入れると、作り直したときに移すボタンが出ます",
                        labels(&missing)
                    ));
                    for m in &missing {
                        fields.push(field(
                            property_label(m).unwrap_or(m),
                            None,
                            Some("（空。HubSpot で入れてください）".to_string()),
                            "「商談実施処理」へ移すのに要る項目",
                        ));
                    }
                    sources.push(FlowDraftSource {
                        label: "足りない項目を HubSpot の取引で入れる".into(),
                        url: Some(task.hubspot_url.clone()),
                        ..Default::default()
                    });
                    "実施の証拠がある（要る項目が足りない）".to_string()
                } else {
                    would_write.push(WouldWrite {
                        label: "ステージ".into(),
                        object: "deals".into(),
                        id: task.object_id.clone(),
                        property: "dealstage".into(),
                        from: Some(text_of(props, "dealstage")),
                        to: stage_id,
                        from_text: Some("アポ日確定".into()),
                        to_text: Some(DONE_LABEL.into()),
                        pipeline_id: Some(BPO_PIPELINE.into()),
                    });
                    switch = Some(WRITE_STAGES.read());
                    format!("「{DONE_LABEL}」へ移す案")
                }
            } else {
                warnings.push(format!(
                    "「{DONE_LABEL}」がステージの一覧に見つかりません。管理者に知らせてください。ステージは書きません"
                ));
                "実施の証拠がある（ステージは書きません）".to_string()
            };

            // だれが押せるか。この「やること」の担当 (SV など) が取引の担当とは限らない
            let who = super::premeeting::read_owner_name(hs, &text_of(props, "hubspot_owner_id"))
                .await
                .map(|n| format!("取引の担当（{n}さん）か管理者"))
                .unwrap_or_else(|| "取引の担当か管理者".to_string());
            let mut not_held = None;
            if held {
                fields.push(field(
                    "ステージを移せる人",
                    None,
                    Some(who),
                    "HubSpot への書き込みの決まり（取引の担当か管理者だけ）",
                ));
            } else if !maybe_held && !incomplete && !ahead {
                not_held = Some(not_held_draft(task, props, not_done_stage, today, who));
            }

            let mut drafts = vec![FlowDraft {
                id: "stage".into(),
                kind: FlowDraftKind::StageMove,
                title,
                fields,
                warnings,
                would_write,
                switch,
                sources,
                ..Default::default()
            }];
            drafts.extend(not_held);
            Ok(drafts)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::drafts::switch::FlowSwitchMode;
    use crate::flow::{AssigneeSource, FlowObjectType};
    use crate::hubspot::{ClientOptions, HubSpotClient};
    use axum::{extract::Request, http::StatusCode, Router};
    use serde_json::{json, Value};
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
            carried_count: None,
            meeting_on: None,
            ends_on: None,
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
        /// batch read で、関連にある取引の中身が返らない
        lost: bool,
    }

    fn responder(w: World) -> Responder {
        let w = Arc::new(w);
        Arc::new(move |method: &str, path: &str, _b: &Value| {
            let w = w.clone();
            match (method, path) {
                ("GET", p) if p == format!("/crm/v3/objects/deals/{DEAL_ID}") => w.deal.clone(),
                ("GET", "/crm/v3/owners/1") => {
                    json!({"id": "1", "firstName": "一号", "lastName": "担当"})
                }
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
                    json!({ "results": if w.lost { vec![] } else { w.other_deals.clone() } })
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
            lost: false,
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
        let mut ctx = DraftCtx::for_test(Some(client(&base)), None);
        // 商談 (12/16) の翌営業日の木曜
        ctx.now = DateTime::parse_from_rfc3339("2026-12-17T10:00:00+09:00").unwrap();
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        (drafts, seen)
    }

    #[tokio::test]
    async fn 証拠が無ければ未実施と決めつけない() {
        let (drafts, seen) = build(world(deal(&[]))).await;
        assert_eq!(drafts.len(), 2);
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
        // 人が移す場合に要る項目を出す。そろうまで書く値もボタンも出さない
        let n = &drafts[1];
        assert_eq!(n.id, "not_held");
        assert!(n.warnings[0].contains("確かめてから押してください"));
        assert!(n.warnings.iter().any(|w| w.contains("「商談未実施理由」")));
        assert!(n.would_write.is_empty() && n.switch.is_none());
        no_writes(&seen);
    }

    /// 「商談未実施処理」の必須項目がそろった取引
    const NOT_HELD: [(&str, &str); 4] = [
        ("shoudanmijisshiriyuu", "先方都合"),
        ("shitsuchuujiki", "未定"),
        ("shoudanmijisshiriyuushousai", "当日に連絡がつかない"),
        ("bposashimodoshi", "はい"),
    ];

    #[tokio::test]
    async fn 未実施の案は要る項目がそろったときだけ_次回架電日と一緒に出す() {
        // 今日は 2026-12-17 (木)。空・過ぎた日なら翌営業日、今日以降・読めない日なら変えない
        for (now, from, to) in [
            (None, None, Some("2026-12-18")),
            (Some("2026-12-01"), Some("2026-12-01"), Some("2026-12-18")),
            (Some("2026-12-17"), Some("2026-12-17"), None),
            (Some("2026-12-20"), Some("2026-12-20"), None),
            (Some("来週"), None, None),
        ] {
            let mut props = NOT_HELD.to_vec();
            props.extend(now.map(|v| (NEXT_CALL, v)));
            let (drafts, seen) = build(world(deal(&props))).await;
            let d = &drafts[1];
            assert_eq!(d.id, "not_held", "{now:?}");
            assert_eq!(d.fields[0].current.as_deref(), from, "{now:?}");
            assert_eq!(d.fields[0].proposed.as_deref(), to, "{now:?}");
            assert_eq!(d.would_write[0].property, "dealstage");
            assert_eq!(d.would_write[0].to, "1330563334");
            assert_eq!(
                d.would_write
                    .get(1)
                    .map(|w| (w.property.as_str(), w.to.as_str())),
                to.map(|t| (NEXT_CALL, t)),
                "{now:?}"
            );
            let sw = d.switch.as_ref().unwrap();
            assert_eq!(
                (sw.name.as_str(), sw.mode),
                ("FLOW_WRITE_STAGES", FlowSwitchMode::Off)
            );
            no_writes(&seen);
        }
    }

    #[tokio::test]
    async fn 商談があったかもしれない記録があれば未実施の案を出さない() {
        let mut moved = world(deal(&NOT_HELD));
        moved.notes = vec![note("301", "2026-12-17 14:00", true)];
        let mut entered = NOT_HELD.to_vec();
        entered.push(("hs_v2_date_entered_52035887", "2026-12-16"));
        for w in [moved, world(deal(&entered))] {
            let (drafts, _) = build(w).await;
            assert_eq!(drafts.len(), 1);
            assert!(drafts[0].would_write.is_empty());
            assert!(drafts[0]
                .warnings
                .iter()
                .any(|w| w.contains("商談があったかもしれない記録")));
        }
        // 前の商談のメモだけなら、案は出す
        let mut before = world(deal(&NOT_HELD));
        before.notes = vec![note("301", "2026-12-10 14:00", true)];
        assert_eq!(build(before).await.0.len(), 2);
    }

    #[tokio::test]
    async fn 商談がこれからの取引と_記録を全部読めないときは_未実施の案を出さない() {
        let day = |d: &str| {
            let mut p = NOT_HELD.to_vec();
            p.push(("scheduled_business_meeting_date", d));
            deal(&p.iter().map(|(k, v)| (*k, *v)).collect::<Vec<_>>())
        };
        for d in ["2026-12-17", "2026-12-25"] {
            let (drafts, seen) = build(world(day(d))).await;
            assert_eq!(drafts.len(), 1, "{d}");
            assert_eq!(drafts[0].title, "商談はまだこれからです", "{d}");
            assert!(drafts[0].would_write.is_empty());
            no_writes(&seen);
        }
        // 会社の別の取引が 1 件あるのに、中身が返らない
        let mut w = world(deal(&NOT_HELD));
        w.companies = vec![COMPANY_ID.into()];
        w.other_deals = vec![json!({"id": "777"})];
        w.lost = true;
        let (drafts, _) = build(w).await;
        assert_eq!(drafts.len(), 1);
        let ws = &drafts[0].warnings;
        assert!(
            ws.iter().any(|x| x.contains("1 件を読めませんでした")),
            "{ws:?}"
        );
        assert!(
            ws.iter().any(|x| x.contains("全部は読めなかった")),
            "{ws:?}"
        );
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
        assert_eq!(d.fields[0].proposed.as_deref(), Some("実施の証拠がある"));
        assert!(d.sources.iter().any(|s| s.label.contains("録画と商談メモ")));
        // だれが押せるか
        let who = d.fields.iter().find(|f| f.label == "ステージを移せる人");
        assert_eq!(
            who.unwrap().proposed.as_deref(),
            Some("取引の担当（担当一号さん）か管理者")
        );
        no_writes(&seen);
    }

    /// この取引の商談後のステージは参考だけ (実施とは判定しない)
    #[tokio::test]
    async fn 商談後のステージだけでは実施と判定しない() {
        for day in ["2026-12-16", "2026-12-01"] {
            let (drafts, seen) = build(world(deal(&[("hs_v2_date_entered_52035887", day)]))).await;
            let d = &drafts[0];
            assert_eq!(d.title, "証拠が無い（人が確かめる）");
            assert!(d.would_write.is_empty() && d.switch.is_none());
            assert_eq!(
                d.sources.iter().any(|s| s.label.starts_with("参考：")),
                day == "2026-12-16"
            );
            no_writes(&seen);
        }
    }

    #[tokio::test]
    async fn 必須項目が空なら移すボタンを出さず_項目の名前とリンクを出す() {
        let mut w = world(deal(&[("shoudanfb", "")]));
        w.notes = vec![note("301", "2026-12-16 14:00", true)];
        let (drafts, seen) = build(w).await;
        let d = &drafts[0];
        assert_eq!(d.title, "実施の証拠がある（要る項目が足りない）");
        assert!(d.would_write.is_empty());
        assert!(d.switch.is_none());
        assert!(d.warnings.iter().any(|w| w.contains("「アポ質FB」")));
        assert!(d.fields.iter().any(|f| f.label == "アポ質FB"));
        assert!(d
            .sources
            .iter()
            .any(|s| s.label.contains("足りない項目") && s.url.is_some()));
        // 項目の内部名を画面に出さない
        let shown = serde_json::to_string(d).unwrap();
        assert!(!shown.contains("shoudanfb"), "{shown}");
        no_writes(&seen);
    }

    /// 別の取引は、商談予定日が同じときだけ参考に出す。どれも実施とは判定しない
    #[tokio::test]
    async fn 同じ会社の別の取引は_予定日が同じときだけ参考に出す() {
        for (planned, shown) in [("2026-12-16", true), ("2026-12-10", false), ("", false)] {
            let mut w = world(deal(&[]));
            w.companies = vec![COMPANY_ID.to_string()];
            w.other_deals = vec![json!({
                "id": "210",
                "properties": {
                    "dealname": "同じ会社の別の取引",
                    "pipeline": "21724969",
                    "dealstage": "52035887",
                    "scheduled_business_meeting_date": planned,
                    "hs_v2_date_entered_52035887": "2026-12-16"
                }
            })];
            let (drafts, seen) = build(w).await;
            let d = &drafts[0];
            assert_eq!(d.title, "証拠が無い（人が確かめる）", "{planned}");
            assert!(d.would_write.is_empty() && d.switch.is_none());
            assert_eq!(
                d.sources.iter().any(|s| s.label.contains("別の取引")),
                shown,
                "{planned}"
            );
            no_writes(&seen);
        }
    }

    #[tokio::test]
    async fn 別の日の商談メモは証拠にしない() {
        let mut w = world(deal(&[]));
        w.notes = vec![note("301", "2026-12-10 14:00", true)];
        let (drafts, _) = build(w).await;
        assert_eq!(drafts[0].title, "証拠が無い（人が確かめる）");
        assert!(drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("別の日（2026-12-10）")));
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

        // 人が商談の前に書いたメモは、実施の証拠にしない
        let before = "<p>アポの引き継ぎ 商談日時 2026-12-16 14:00 よろしくお願いします</p>";
        assert!(parse_note("304", before, None).is_none());

        // 見出しに日時が無ければメモの時刻を使う
        let n = parse_note(
            "303",
            "<p>商談日時 未定／Zoom主催 担当一号</p>",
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
