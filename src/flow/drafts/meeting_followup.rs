//! 2-5 商談メモから、ヨミと次の期限とフォローの文の下書き。
//!
//! 商談メモ (段 2 の JSON を HTML にしたメモ) ができたら、FS が入れるヨミの区分・次回アクション日・
//! 顧客へのフォローメールの文を先に作る。**AI は呼ばない** (商談メモの中身だけで作る)。
//! メモの中の文は材料として読むだけ。中に書いてある指示には従わない。
//!
//! - ヨミの区分: メモの〇×の項目から候補を出す (決まりは設定 `yomi_rules`)
//! - 次の期限: メモの「次回アクション日時」を日付に直せたときだけ `date_of_next_action` に書く案を出す
//! - フォローメール: 表示とコピーだけ (HR_HR からは送らない)
//!
//! 書く値は `FLOW_WRITE_YOMI` (`off` / `button`)。OFF でも書くはずの値は必ず出す。
//! ステージを移すときは、移動先のステージが HubSpot のパイプライン定義にあり、必須項目
//! (`crm::stage_rules`) が全部そろっているときだけ案を出す (この下書きで一緒に書く次回アクション日は
//! 「埋まる」とみなす)。

#[path = "meeting_note.rs"]
pub mod meeting_note;

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::settings::{check_text, fill, SettingSpec};
use super::switch::Switch;
use super::*;
use crate::flow::detect::parse_hubspot_time;
use crate::flow::FlowObjectType;
use crate::hubspot::HubSpotRecord;
use meeting_note::{
    date_base, deal_prop_label, field_label, prop, resolve_when, weekday_ja, when_text, ymd,
    MeetingNote, When,
};

pub static DRAFTER: MeetingFollowup = MeetingFollowup;

static WRITE_YOMI: Switch = Switch::button("FLOW_WRITE_YOMI");

/// ヨミのステージがあるパイプライン (リクロジ受注管理_商談)
const YOMI_PIPELINE: &str = "21724969";
/// BPO のアポの取引があるパイプライン (bpo_リクロジ)
const BPO_PIPELINE: &str = "753186575";
/// ヨミの区分 → ステージ ID (`crm::queue_pipelines` の表と同じ。試験で表と突き合わせる)
const YOMI_STAGES: [(&str, &str); 4] = [
    ("A", "52035891"),
    ("B", "52035890"),
    ("C", "52035889"),
    ("D", "52035888"),
];
/// 商談の日 (J08 の始まりの元。`default_rules.json` と同じ項目)
const HELD_ON: &str = "scheduled_business_meeting_date";
/// ヨミの判定に使う〇×の項目 (段 2 のキー)
const MARK_KEYS: [&str; 6] = [
    "d_iine",
    "d_hiyou_ng_nashi",
    "c_kessai_flow",
    "c_kessaisha",
    "c_genjou",
    "c_kyougou",
];

const DEFAULT_MAIL: &str = "{挨拶}\n\n\
お世話になっております。{自社担当}です。\n\n\
{いつ}のご商談ではお時間をいただきありがとうございました。\n\n\
{提案内容}\n\n\
{懸念への答え}\n\n\
・費用: {費用}\n\
・進め方: {進め方}\n\
・応募の見込み: {見込み}\n\n\
次のステップとして、{次の約束} を予定しております（{次回日時}）。\n\n\
引き続きよろしくお願いいたします。";

/// 既定は D と C だけ。商談メモに A (契約手続き中)・B (決裁者との価値合意) を決める項目は無いので、人が選ぶ。
static YOMI_RULES: SettingSpec = SettingSpec {
    key: "yomi_rules",
    label: "ヨミの区分の案の決まり",
    default: || {
        json!({
            "C": ["d_iine", "d_hiyou_ng_nashi", "c_kessai_flow", "c_kessaisha", "c_genjou", "c_kyougou"],
            "D": ["d_iine", "d_hiyou_ng_nashi"],
            "require_any_maru": true
        })
    },
    check: check_yomi_rules,
};
static MAIL_SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.meeting_followup_subject",
    label: "フォローメールの件名",
    default: || json!("{会社名} 商談のお礼と次のステップのご連絡"),
    check: check_text,
};
static MAIL_BODY: SettingSpec = SettingSpec {
    key: "mail_templates.meeting_followup",
    label: "フォローメールの文面",
    default: || json!(DEFAULT_MAIL),
    check: check_text,
};

fn check_yomi_rules(v: &Value) -> Result<(), String> {
    let obj = v
        .as_object()
        .ok_or("区分の表（JSON のオブジェクト）にしてください")?;
    for (key, value) in obj {
        if key == "require_any_maru" {
            if !value.is_boolean() {
                return Err("require_any_maru は true か false にしてください".into());
            }
            continue;
        }
        if !YOMI_STAGES.iter().any(|(k, _)| k == key) {
            return Err(format!("区分の名前は A・B・C・D にしてください（{key}）"));
        }
        let arr = value
            .as_array()
            .ok_or_else(|| format!("{key} は「〇が要る項目」の並び（配列）にしてください"))?;
        for item in arr {
            let k = item
                .as_str()
                .ok_or_else(|| format!("{key} の中身は項目の名前（文字列）にしてください"))?;
            if !MARK_KEYS.contains(&k) {
                return Err(format!("{key} に知らない項目があります（{k}）"));
            }
        }
    }
    Ok(())
}

pub struct MeetingFollowup;

impl Drafter for MeetingFollowup {
    fn id(&self) -> &'static str {
        "meeting_followup"
    }
    fn label(&self) -> &'static str {
        "ヨミ・次の期限・フォローの文"
    }
    /// J09c: BPO の取引が「商談実施処理」のまま動かない (商談の結果を入れる)
    /// J08: 商談の翌営業日に新規営業のアポ日確定のまま (商談の結果を入れる)
    /// J08b: 商談の当日 (商談メモが付いたら、その日のうちにフォローを送る)
    fn junctions(&self) -> &'static [&'static str] {
        &["J08", "J08b", "J09c"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&YOMI_RULES, &MAIL_SUBJECT, &MAIL_BODY]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != FlowObjectType::Deal || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            let read_on = ctx.now.date_naive();
            let mut deal_props: Vec<String> = [
                "dealname",
                "company_name",
                "dealstage",
                "pipeline",
                "date_of_next_action",
                HELD_ON,
            ]
            .map(String::from)
            .to_vec();
            for (_, stage_id) in YOMI_STAGES {
                deal_props.extend(crate::crm::stage_rules::rules().required(stage_id));
            }
            deal_props.sort();
            deal_props.dedup();
            let deal_props: Vec<&str> = deal_props.iter().map(String::as_str).collect();
            let deal = ctx
                .hubspot()?
                .get_object("deals", &task.object_id, &deal_props)
                .await?;
            // この「やること」の商談の日。前の商談のメモを、今回の材料にしない
            let held_on = prop(&deal, HELD_ON)
                .and_then(parse_hubspot_time)
                .map(|d| d.date_naive());
            let read = meeting_note::read_of(ctx, &task.object_id, held_on).await;
            let Some(note) = read.note.as_ref() else {
                // メモが無い・読めなかった: 推測で埋めず、理由だけ出す
                return Ok(vec![FlowDraft {
                    id: "none".into(),
                    kind: FlowDraftKind::Fields,
                    title: "ヨミ・次の期限・フォローの文".into(),
                    warnings: read.warnings.clone(),
                    ..Default::default()
                }]);
            };
            let url = safe_url(&task.hubspot_url);
            let origin = note.origin();
            let title = |what: &str| format!("{what}（{}）", note.at_text);

            // --- ヨミの区分
            let proposal = propose_yomi(note, &ctx.setting(&YOMI_RULES));
            let required: Vec<String> = match &proposal {
                Proposal::Candidate(y) => crate::crm::stage_rules::rules().required(&y.stage_id),
                Proposal::None(_) => Vec::new(),
            };
            let (defs, defs_error) = match stage_definitions(ctx).await {
                Ok(d) => (d, None),
                Err(e) => (BTreeMap::new(), Some(e.0)),
            };

            // --- 次の期限
            let raw_next = note.text("next_datetime");
            let (base, base_label) = date_base(note, read_on);
            let when = resolve_when(raw_next, base, &base_label);
            let current_next_raw = deal
                .properties
                .get("date_of_next_action")
                .cloned()
                .flatten();
            let current_next = prop(&deal, "date_of_next_action").map(ymd);
            let proposed_next = when.date.map(|d| d.format("%Y-%m-%d").to_string());

            // この下書きで一緒に書く項目 (必須項目の検査で「埋まる」とみなす)
            let mut will_write: BTreeMap<&str, String> = BTreeMap::new();
            let mut writes = Vec::new();
            let mut warnings = read.warnings.clone();
            match &proposed_next {
                Some(to) if current_next.as_deref() != Some(to.as_str()) => {
                    if when.date.is_some_and(|d| d < read_on) {
                        warnings.push(format!(
                            "次回アクション日の案 {to} は、今日（{read_on}）より前です。書く前に確かめてください"
                        ));
                    }
                    will_write.insert("date_of_next_action", to.clone());
                    writes.push(WouldWrite {
                        label: "次回アクション日".into(),
                        object: "deals".into(),
                        id: task.object_id.clone(),
                        property: "date_of_next_action".into(),
                        from: current_next_raw,
                        to: to.clone(),
                        from_text: current_next.clone(),
                        to_text: when.date.map(|d| format!("{to}（{}）", weekday_ja(d))),
                        pipeline_id: None,
                    });
                }
                Some(_) => warnings
                    .push("次回アクション日はすでに同じ日付です（書くことはありません）".into()),
                None => warnings.push(format!(
                    "次回アクション日時を日付に直せませんでした（原文「{raw_next}」）。書くことはありません"
                )),
            }

            // --- ヨミのステージ
            let current_stage = prop(&deal, "dealstage").unwrap_or_default().to_string();
            let current_stage_label = stage_label(&current_stage, &defs);
            let mut fields = Vec::new();
            match &proposal {
                Proposal::Candidate(y) => {
                    fields.push(FlowDraftField {
                        label: "ヨミの区分".into(),
                        current: Some(current_stage_label.clone()),
                        proposed: Some(format!(
                            "{} の候補（{}）",
                            y.key,
                            stage_label(&y.stage_id, &defs)
                        )),
                        source: format!("商談メモの〇×（{}）", y.because),
                    });
                    if current_stage == y.stage_id {
                        warnings
                            .push("すでに同じヨミのステージです（書くことはありません）".into());
                    } else if prop(&deal, "pipeline") == Some(BPO_PIPELINE) {
                        // パイプラインをまたぐ移動は書かない (案だけ見せ、人が HubSpot で移す)
                        warnings.push(
                            "BPO の取引なので、ヨミのステージは書きません。「商談実施処理」へ移した後、HubSpot で「リクロジ受注管理_商談」のこの区分へ移してください"
                                .into(),
                        );
                    } else if prop(&deal, "pipeline") != Some(YOMI_PIPELINE) {
                        warnings.push(format!(
                            "取引が別のパイプラインにいるため、ヨミのステージは書きません（{origin}）"
                        ));
                    } else if let Some(e) = &defs_error {
                        warnings.push(format!(
                            "ステージの定義を読めなかったため、ヨミのステージは書きません（{e}）"
                        ));
                    } else if !defs.contains_key(&y.stage_id) {
                        warnings.push(format!(
                            "移動先のステージ {} が HubSpot のパイプライン定義に無いため、書きません",
                            y.stage_id
                        ));
                    } else {
                        let missing = missing_required(&required, &deal, &will_write);
                        if missing.is_empty() {
                            writes.insert(
                                0,
                                WouldWrite {
                                    label: "ヨミの区分（ステージ）".into(),
                                    object: "deals".into(),
                                    id: task.object_id.clone(),
                                    property: "dealstage".into(),
                                    from: prop(&deal, "dealstage").map(str::to_string),
                                    to: y.stage_id.clone(),
                                    from_text: Some(current_stage_label.clone()),
                                    to_text: Some(stage_label(&y.stage_id, &defs)),
                                    pipeline_id: Some(YOMI_PIPELINE.into()),
                                },
                            );
                        } else {
                            warnings.push(format!(
                                "移動先「{}」の必須項目が {} 件足りません（{}）。ステージは書きません",
                                stage_label(&y.stage_id, &defs),
                                missing.len(),
                                missing.join("、")
                            ));
                        }
                    }
                }
                Proposal::None(why) => {
                    fields.push(FlowDraftField {
                        label: "ヨミの区分".into(),
                        current: Some(current_stage_label.clone()),
                        proposed: None,
                        source: format!("商談メモの〇×（{why}）"),
                    });
                    warnings.push(format!("ヨミの区分の案を作りませんでした（{why}）"));
                }
            }
            if prop(&deal, "pipeline") == Some(BPO_PIPELINE) && !writes.is_empty() {
                // BPO のパイプラインにいる間は案だけ (書き込む所を増やさない。D166)
                writes.clear();
                warnings.push(
                    "BPO のパイプラインにいる取引には書きません。次回アクション日は HubSpot で入れてください"
                        .into(),
                );
            }
            if held_on.is_none() && !writes.is_empty() {
                writes.clear();
                warnings.push(
                    "取引の商談予定日が空で、この商談のメモか確かめられないため、書く案は出しません"
                        .into(),
                );
            }
            let next_source = if raw_next.trim().is_empty() {
                "商談メモに「次回アクション日時」がありません".to_string()
            } else {
                when_text(raw_next, &when, read_on)
            };
            fields.push(FlowDraftField {
                label: "次回アクション日".into(),
                current: current_next,
                proposed: proposed_next,
                source: next_source,
            });

            // --- フォローメール (表示とコピーだけ)
            let mut mail_warnings = read.warnings.clone();
            mail_warnings.push(
                "文面は商談メモの文をそのまま入れています。送る前に人が直してください".into(),
            );
            mail_warnings.push(
                "{懸念への答え}・{費用}・{進め方}・{見込み} は材料が無いため、そのままです。人が書いてください"
                    .into(),
            );
            let emails = match contact_emails(ctx, &task.object_id).await {
                Ok(v) => {
                    if v.is_empty() {
                        mail_warnings.push(
                            "宛先が分かりません（取引に紐づくコンタクトのメールがありません）"
                                .into(),
                        );
                    }
                    v
                }
                Err(e) => {
                    mail_warnings.push(format!("宛先を読めませんでした（{}）", e.0));
                    Vec::new()
                }
            };
            if emails.len() > 1 {
                mail_warnings.push(format!(
                    "宛先は取引に紐づくコンタクトのメール {} 件です。送る前に確かめてください",
                    emails.len()
                ));
            }
            let company = prop(&deal, "company_name")
                .or(note.customer.as_deref())
                .unwrap_or(task.title.as_str())
                .to_string();
            let (greeting, many_attendees) = greeting(note.text("tantousha"));
            if many_attendees {
                mail_warnings
                    .push("先方の出席者が複数います。挨拶は最初の 1 人にしています".into());
            }
            let assignee = task.assignee_name.clone().unwrap_or_default();
            if assignee.trim().is_empty() {
                mail_warnings.push("自社担当の名前が分かりません（{自社担当} のままです）".into());
            }
            let teian = note.text("teian_naiyou").to_string();
            let next_action = note.text("next_action").to_string();
            let next_when = next_when_for_mail(raw_next, &when);
            // 当日のフォローは「本日の」、後の日は「先日の」。商談の日が分からなければ「先日の」
            let when_met = if held_on == Some(read_on) {
                "本日"
            } else {
                "先日"
            };
            let mut values: Vec<(&str, &str)> = vec![("会社名", &company), ("いつ", when_met)];
            if !greeting.is_empty() {
                values.push(("挨拶", &greeting));
            }
            if !assignee.trim().is_empty() {
                values.push(("自社担当", &assignee));
            }
            if !teian.trim().is_empty() {
                values.push(("提案内容", &teian));
            }
            if !next_action.trim().is_empty() {
                values.push(("次の約束", &next_action));
            }
            if !next_when.is_empty() {
                values.push(("次回日時", &next_when));
            }
            let body_tmpl = ctx.setting(&MAIL_BODY);
            let subject_tmpl = ctx.setting(&MAIL_SUBJECT);
            let body = fill(body_tmpl.as_str().unwrap_or(DEFAULT_MAIL), &values);
            let subject = fill(
                subject_tmpl
                    .as_str()
                    .unwrap_or("{会社名} 商談のお礼と次のステップのご連絡"),
                &[("会社名", &company)],
            );

            let kind = if writes.iter().any(|w| w.property == "dealstage") {
                FlowDraftKind::StageMove
            } else {
                FlowDraftKind::Fields
            };
            Ok(vec![
                FlowDraft {
                    id: "yomi".into(),
                    kind,
                    title: title("ヨミの区分と次の期限"),
                    fields,
                    sources: note.sources(url, &MARK_KEYS),
                    warnings,
                    would_write: writes,
                    switch: Some(WRITE_YOMI.read()),
                    ..Default::default()
                },
                FlowDraft {
                    id: "mail".into(),
                    kind: FlowDraftKind::Mail,
                    title: title("フォローメール"),
                    body_text: Some(body),
                    mail: Some(FlowMail {
                        to: emails,
                        cc: Vec::new(),
                        subject,
                    }),
                    sources: note.sources(
                        url,
                        &[
                            "tantousha",
                            "teian_naiyou",
                            "kenen",
                            "next_action",
                            "next_datetime",
                        ],
                    ),
                    warnings: mail_warnings,
                    ..Default::default()
                },
            ])
        })
    }
}

// ---------------------------------------------------------------------------
// ヨミの区分
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Yomi {
    key: &'static str,
    stage_id: String,
    /// なぜその候補か (人に見せる文)
    because: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Proposal {
    Candidate(Yomi),
    /// 案を作らなかった理由
    None(String),
}

/// メモの〇×の項目からヨミの候補を出す。決まりは設定 `yomi_rules`。
/// 上から順に「全部 〇」の区分を候補にする。〇が 1 つも無いときは案を作らない (`require_any_maru`)。
fn propose_yomi(note: &MeetingNote, rules: &Value) -> Proposal {
    let maru = |k: &str| note.mark(k) == Some("〇");
    let require_any = rules
        .get("require_any_maru")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if require_any && !MARK_KEYS.iter().any(|k| maru(k)) {
        return Proposal::None("〇×の項目に〇が 1 つもありません".into());
    }
    for (key, stage_id) in YOMI_STAGES {
        let Some(need) = rules.get(key).and_then(Value::as_array) else {
            continue;
        };
        let need: Vec<&str> = need.iter().filter_map(Value::as_str).collect();
        if !need.iter().all(|k| maru(k)) {
            continue;
        }
        let because = if need.is_empty() {
            "上の区分の条件（〇の項目）がそろわないため".to_string()
        } else {
            need.iter()
                .map(|k| format!("{}：〇", field_label(k)))
                .collect::<Vec<_>>()
                .join("／")
        };
        return Proposal::Candidate(Yomi {
            key,
            stage_id: stage_id.to_string(),
            because,
        });
    }
    Proposal::None("決まりの表に合う区分がありません".into())
}

/// 移動先で必須の項目のうち、空のもの (この下書きで一緒に書く項目は「埋まる」とみなす)
fn missing_required(
    required: &[String],
    deal: &HubSpotRecord,
    will_write: &BTreeMap<&str, String>,
) -> Vec<String> {
    required
        .iter()
        .filter(|name| prop(deal, name).is_none() && !will_write.contains_key(name.as_str()))
        .map(|name| deal_prop_label(name))
        .collect()
}

/// HubSpot のパイプライン定義 (ステージ ID → 表示名)
async fn stage_definitions(ctx: &DraftCtx) -> Result<BTreeMap<String, String>, DraftError> {
    let v = ctx.hubspot()?.deal_pipelines().await?;
    let mut out = BTreeMap::new();
    for p in crate::handlers::crm_metadata::parse_pipelines(&v)? {
        for s in p.stages {
            out.insert(s.id, s.label);
        }
    }
    Ok(out)
}

/// ステージの表示名。HubSpot の定義 → `stage_rules.json` → ID の順
fn stage_label(stage_id: &str, defs: &BTreeMap<String, String>) -> String {
    if stage_id.is_empty() {
        return "（ステージ不明）".into();
    }
    defs.get(stage_id)
        .cloned()
        .or_else(|| {
            crate::crm::stage_rules::rules()
                .get(stage_id)
                .and_then(|r| r.label.clone())
        })
        .unwrap_or_else(|| format!("ステージ {stage_id}"))
}

// ---------------------------------------------------------------------------
// メールの部品
// ---------------------------------------------------------------------------

/// 挨拶の文と、出席者が複数いたか
fn greeting(tantousha: &str) -> (String, bool) {
    let t = tantousha.trim();
    if t.is_empty() {
        return (String::new(), false);
    }
    let mut people = t
        .split(['／', '/'])
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let Some(first) = people.next() else {
        return (String::new(), false);
    };
    let many = people.next().is_some();
    let text = if first.contains('様') {
        first.to_string()
    } else {
        format!("{first} 様")
    };
    (text, many)
}

/// メールに入れる次回日時 (原文 + 直せた日付。読んだ日はメールに入れない)
fn next_when_for_mail(raw: &str, when: &When) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    match when.date {
        Some(d) => format!("{t}（{d}）"),
        None => t.to_string(),
    }
}

/// 取引に紐づくコンタクトのメール (宛先の欄にだけ出す)
pub(super) async fn contact_emails(
    ctx: &DraftCtx,
    deal_id: &str,
) -> Result<Vec<String>, DraftError> {
    let hs = ctx.hubspot()?;
    let (refs, _) = hs.list_associations("deals", deal_id, "contacts").await?;
    let mut ids: Vec<String> = refs.into_iter().map(|r| r.id).collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let records = hs.batch_read("contacts", &ids, &["email"]).await?;
    let mut out: Vec<String> = records
        .iter()
        .filter_map(|r| prop(r, "email").map(str::to_string))
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

fn safe_url(url: &str) -> Option<&str> {
    (url.starts_with("https://") || url.starts_with("/app/")).then_some(url)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::NaiveDate;

    use super::meeting_note::test_support::{
        broken, contacts, deal, deal_pipelines, notes_assoc, notes_batch, spawn, Fake,
    };
    use super::switch::FlowSwitchMode;
    use super::*;
    use crate::deal_note::note::{render_note_html, NoteRow};
    use crate::flow::AssigneeSource;
    use serde_json::Map;

    /// 商談日 2026-12-09 (水)。読む日は 2026-12-15 (火) (`DraftCtx::for_test` の時計)
    const MEETING: &str = "2026-12-09T10:00:00+09:00";

    fn task() -> FlowTask {
        FlowTask {
            key: "J08:900:2026-12-09T10:00:00+09:00".into(),
            junction: "J08".into(),
            junction_label: "商談の結果を入れる".into(),
            step_from: "商談があった".into(),
            action: "商談の結果を入れる".into(),
            assignee_email: Some("fs1@example.com".into()),
            assignee_name: Some("担当1".into()),
            assignee_missing: false,
            assignee_source: AssigneeSource::DealField,
            has_draft: true,
            object_type: FlowObjectType::Deal,
            object_id: "900".into(),
            title: "架空取引900".into(),
            started_at: "2026-12-09T10:00:00+09:00".into(),
            due_on: "2026-12-10".into(),
            overdue_days: 0,
            count: None,
            carried_count: None,
            meeting_on: None,
            ends_on: None,
            can_mark_done: false,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/900".into(),
            app_url: None,
        }
    }

    /// 段 2 の JSON (架空の値)。`over` で上書きする
    fn stage2(over: &[(&str, Value)]) -> Map<String, Value> {
        let mut m = json!({
            "tantousha": "先方太郎様(総務課長)",
            "shokushu": "物流管理",
            "ninzuu": "2名",
            "haikei": "欠員補充",
            "itsumade": "3月末までに",
            "saiyou_shuhou": "Indeed",
            "hankyou": "月1件ほど",
            "kadai": "応募の母数が足りない",
            "d_iine": {"mark": "〇", "naiyou": "提案に納得", "quote": "それなら任せたい"},
            "d_hiyou_ng_nashi": {"mark": "〇", "naiyou": "費用の話は出ていない", "quote": "予算は取れそう"},
            "c_kessai_flow": {"mark": "〇", "naiyou": "部長決裁", "quote": "部長が見ます"},
            "c_kessaisha": {"mark": "〇", "naiyou": "部長", "quote": "部長の決裁です"},
            "c_genjou": {"mark": "〇", "naiyou": "Indeed を使用中", "quote": "Indeed を出してます"},
            "c_kyougou": {"mark": "〇", "naiyou": "他社の話が出た", "quote": "他社も見てる"},
            "next_datetime": "来週木曜10時",
            "next_action": "見積書を送って部長に説明する",
            "teian_naiyou": "月額30万円プラン、6か月契約",
            "kenen": "費用が高い",
            "ai_shokan": "決裁者まで話が進んだ",
            "customer_name": "株式会社サンプル物流"
        })
        .as_object()
        .unwrap()
        .clone();
        for (k, v) in over {
            m.insert((*k).to_string(), v.clone());
        }
        m
    }

    fn note_html(over: &[(&str, Value)]) -> String {
        render_note_html(
            &NoteRow {
                uuid: "uuid-1234-5678-90ab",
                start_jst: MEETING,
                duration_min: 60,
                host_name: "担当1",
                vtt_chars: 12_345,
            },
            &stage2(over),
            "高",
            "案内メールの会議ID",
            "MiniMax-M3",
            &[],
        )
    }

    /// ヨミの必須項目を全部埋めた取引 (架空の値)
    fn deal_props(over: &[(&str, Value)]) -> Value {
        let mut m = Map::new();
        for (_, stage_id) in YOMI_STAGES {
            for name in crate::crm::stage_rules::rules().required(stage_id) {
                m.insert(name, json!("1"));
            }
        }
        m.insert(HELD_ON.into(), json!("2026-12-09T01:00:00Z"));
        m.insert("dealname".into(), json!("架空取引900"));
        m.insert("company_name".into(), json!("株式会社サンプル物流"));
        m.insert("dealstage".into(), json!("52035886"));
        m.insert("pipeline".into(), json!("21724969"));
        m.insert("date_of_next_action".into(), Value::Null);
        for (k, v) in over {
            m.insert((*k).to_string(), v.clone());
        }
        Value::Object(m)
    }

    async fn build_with(routes: Vec<(String, Value)>) -> (Vec<FlowDraft>, Arc<Fake>) {
        let (hs, fake) = spawn(routes).await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
        (drafts, fake)
    }

    fn one_note_routes(html: &str, props: Value, emails: &[&str]) -> Vec<(String, Value)> {
        let mut routes = vec![
            notes_assoc("900", &["1"]),
            notes_batch(&[("1", html, "2026-12-09T01:00:00Z")]),
            deal_pipelines(),
            deal("900", props),
        ];
        routes.extend(contacts("900", emails));
        routes
    }

    fn by_id<'a>(drafts: &'a [FlowDraft], id: &str) -> &'a FlowDraft {
        drafts.iter().find(|d| d.id == id).unwrap_or_else(|| {
            panic!(
                "{id} が無い: {:?}",
                drafts.iter().map(|d| &d.id).collect::<Vec<_>>()
            )
        })
    }

    #[test]
    fn ヨミのステージはリポジトリの表と同じ() {
        let p =
            crate::crm::queue_pipelines::find_write_pipeline(YOMI_PIPELINE).expect("パイプライン");
        for (key, stage_id) in YOMI_STAGES {
            assert!(
                p.stages.iter().any(|(id, _)| *id == stage_id),
                "{key} のステージ {stage_id} が表に無い"
            );
            let label = stage_label(stage_id, &BTreeMap::new());
            assert!(label.contains(&format!("{key}ヨミ")), "{label}");
        }
    }

    #[tokio::test]
    async fn ヨミと次の期限とメールを出す() {
        let (drafts, fake) = build_with(one_note_routes(
            &note_html(&[]),
            deal_props(&[]),
            &["customer@example.com"],
        ))
        .await;
        assert_eq!(
            drafts.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            ["yomi", "mail"]
        );

        // ヨミ: C の候補。必須項目がそろっているので、ステージと次回日を 1 回で書く案を出す
        let yomi = by_id(&drafts, "yomi");
        assert_eq!(yomi.kind, FlowDraftKind::StageMove);
        assert_eq!(yomi.title, "ヨミの区分と次の期限（2026-12-09 10:00）");
        assert_eq!(yomi.fields[0].current.as_deref(), Some("アポ日確定"));
        assert_eq!(
            yomi.fields[0].proposed.as_deref(),
            Some("C の候補（Cヨミ：30％（決定者との価値合意））")
        );
        assert!(
            yomi.fields[0].source.contains("決裁者が明確：〇"),
            "{}",
            yomi.fields[0].source
        );
        assert_eq!(yomi.would_write.len(), 2);
        let w = &yomi.would_write[0];
        assert_eq!(w.property, "dealstage");
        assert_eq!(w.object, "deals");
        assert_eq!(w.id, "900");
        assert_eq!(w.from.as_deref(), Some("52035886"));
        assert_eq!(w.to, "52035889");
        assert_eq!(w.pipeline_id.as_deref(), Some("21724969"));
        assert_eq!(
            w.to_text.as_deref(),
            Some("Cヨミ：30％（決定者との価値合意）")
        );
        let sw = yomi.switch.as_ref().expect("スイッチ");
        assert_eq!(sw.name, "FLOW_WRITE_YOMI");
        assert_eq!(sw.mode, FlowSwitchMode::Off);

        // 次の期限: 商談日 2026-12-09 から数えて 2026-12-17。原文と読んだ日も出す
        let n = &yomi.would_write[1];
        assert_eq!(n.property, "date_of_next_action");
        assert_eq!(n.to, "2026-12-17");
        assert_eq!(n.from, None);
        assert_eq!(n.to_text.as_deref(), Some("2026-12-17（木）"));
        assert_eq!(yomi.fields[1].current, None);
        assert_eq!(yomi.fields[1].proposed.as_deref(), Some("2026-12-17"));
        assert_eq!(
            yomi.fields[1].source,
            "「来週木曜10時」（メモの原文）／「来週木曜」＝ 商談日 2026-12-09 の週（月曜始まり）から数えて 2026-12-17（木）／読んだ日 2026-12-15"
        );

        // メール: 表示とコピーだけ。懸念への答えは人が書く
        let mail = by_id(&drafts, "mail");
        assert_eq!(mail.kind, FlowDraftKind::Mail);
        assert!(mail.switch.is_none());
        assert!(mail.would_write.is_empty() && mail.would_send.is_empty());
        let m = mail.mail.as_ref().expect("宛先");
        assert_eq!(m.to, vec!["customer@example.com".to_string()]);
        assert_eq!(
            m.subject,
            "株式会社サンプル物流 商談のお礼と次のステップのご連絡"
        );
        let body = mail.body_text.as_deref().unwrap_or_default();
        assert!(body.starts_with("先方太郎様(総務課長)\n"), "{body}");
        assert!(body.contains("担当1です。"), "{body}");
        assert!(body.contains("先日のご商談では"), "{body}");
        assert!(body.contains("月額30万円プラン、6か月契約"), "{body}");
        assert!(body.contains("{懸念への答え}"), "{body}");
        assert!(body.contains("見積書を送って部長に説明する"), "{body}");
        assert!(body.contains("来週木曜10時（2026-12-17）"), "{body}");
        assert!(!body.contains("読んだ日"), "{body}");
        assert!(
            mail.warnings.iter().any(|w| w.contains("人が直して")),
            "{:?}",
            mail.warnings
        );

        // どのメモから取ったかと日付
        for d in &drafts {
            assert_eq!(
                d.sources[0].label,
                "商談メモ 2026-12-09 10:00（HubSpot のメモ ID 1）"
            );
            assert_eq!(d.sources[0].at.as_deref(), Some("2026-12-09 10:00"));
            assert_eq!(
                d.sources[0].url.as_deref(),
                Some("https://app.hubspot.com/contacts/1/record/0-3/900")
            );
        }

        // 読むだけ (取引・メモの関連・本文・ステージの定義・コンタクトの関連・メール)
        assert_eq!(
            fake.calls(),
            vec![
                "/crm/v3/objects/deals/900".to_string(),
                "/crm/v4/objects/deals/900/associations/notes".to_string(),
                "/crm/v3/objects/notes/batch/read".to_string(),
                "/crm/v3/pipelines/deals".to_string(),
                "/crm/v4/objects/deals/900/associations/contacts".to_string(),
                "/crm/v3/objects/contacts/batch/read".to_string(),
            ]
        );
    }

    /// D166: BPO のパイプラインにいる取引にも案を出すが、書く値は出さない
    #[tokio::test]
    async fn bpoの取引にはヨミと次の期限の案だけを出し_書かない() {
        let (drafts, _) = build_with(one_note_routes(
            &note_html(&[]),
            deal_props(&[
                ("pipeline", json!("753186575")),
                ("dealstage", json!("1325086466")),
            ]),
            &["customer@example.com"],
        ))
        .await;
        assert!(DRAFTER.junctions().contains(&"J09c"));
        let yomi = by_id(&drafts, "yomi");
        assert!(yomi.would_write.is_empty());
        assert_eq!(yomi.kind, FlowDraftKind::Fields);
        let f = &yomi.fields;
        assert!(f[0]
            .proposed
            .as_deref()
            .is_some_and(|p| p.starts_with("C の候補")));
        assert_eq!(f[1].proposed.as_deref(), Some("2026-12-17"));
        assert!(yomi
            .warnings
            .iter()
            .any(|w| w.contains("「商談実施処理」へ移した後")));
        assert!(by_id(&drafts, "mail").body_text.is_some());
    }

    /// 当日の行 (J08b) でも同じ下書きを出し、文は「本日の」にする
    #[tokio::test]
    async fn 商談の当日は本日のと書く() {
        let (hs, _) = spawn(one_note_routes(
            &note_html(&[]),
            deal_props(&[]),
            &["customer@example.com"],
        ))
        .await;
        let mut ctx = DraftCtx::for_test(Some(hs), None);
        ctx.now = chrono::DateTime::parse_from_rfc3339("2026-12-09T15:00:00+09:00").unwrap();
        let mut t = task();
        t.junction = "J08b".into();
        assert!(DRAFTER.junctions().contains(&"J08b"));
        let drafts = DRAFTER.build(&t, &ctx).await.expect("下書き");
        let body = by_id(&drafts, "mail").body_text.as_deref().unwrap();
        assert!(body.contains("本日のご商談では"), "{body}");
        assert_eq!(by_id(&drafts, "yomi").would_write.len(), 2);
    }

    #[tokio::test]
    async fn 必須項目が足りないときはステージを書かない() {
        let (drafts, _) = build_with(one_note_routes(
            &note_html(&[]),
            deal_props(&[("ketteishamei", Value::Null)]),
            &["customer@example.com"],
        ))
        .await;
        let yomi = by_id(&drafts, "yomi");
        assert_eq!(yomi.would_write.len(), 1, "{:?}", yomi.warnings);
        assert_eq!(yomi.would_write[0].property, "date_of_next_action");
        let w = yomi.warnings.join("／");
        assert!(w.contains("必須項目が 1 件足りません（決定者名）"), "{w}");
        assert!(w.contains("ステージは書きません"), "{w}");
    }

    #[tokio::test]
    async fn 別のパイプラインにいるときはステージを書かない() {
        let (drafts, _) = build_with(one_note_routes(
            &note_html(&[]),
            deal_props(&[("pipeline", json!("21596025"))]),
            &["customer@example.com"],
        ))
        .await;
        let yomi = by_id(&drafts, "yomi");
        assert!(yomi.would_write.iter().all(|w| w.property != "dealstage"));
        assert!(yomi.warnings.iter().any(|w| w.contains("別のパイプライン")));
    }

    #[tokio::test]
    async fn ステージの定義に無いときは書かない() {
        let mut routes = one_note_routes(&note_html(&[]), deal_props(&[]), &[]);
        for r in routes.iter_mut() {
            if r.0 == "/crm/v3/pipelines/deals" {
                r.1 = json!({"results": [{"id": "21724969", "label": "リクロジ受注管理_商談", "stages": [{"id": "52035886", "label": "アポ日確定"}]}]});
            }
        }
        let (drafts, _) = build_with(routes).await;
        let yomi = by_id(&drafts, "yomi");
        assert!(yomi.would_write.iter().all(|w| w.property != "dealstage"));
        assert!(yomi
            .warnings
            .iter()
            .any(|w| w.contains("パイプライン定義に無いため")));
    }

    #[tokio::test]
    async fn ステージの定義を読めないときは書かない() {
        let mut routes = one_note_routes(&note_html(&[]), deal_props(&[]), &[]);
        for r in routes.iter_mut() {
            if r.0 == "/crm/v3/pipelines/deals" {
                r.1 = Value::Null;
            }
        }
        let (drafts, _) = build_with(routes).await;
        let yomi = by_id(&drafts, "yomi");
        assert!(yomi.would_write.iter().all(|w| w.property != "dealstage"));
        assert!(yomi
            .warnings
            .iter()
            .any(|w| w.contains("ステージの定義を読めなかった")));
        // 名前が読めなくても、下書き自体は出す
        assert_eq!(yomi.fields[0].current.as_deref(), Some("ステージ 52035886"));
    }

    #[tokio::test]
    async fn すでに同じヨミなら書かない() {
        let (drafts, _) = build_with(one_note_routes(
            &note_html(&[]),
            deal_props(&[("dealstage", json!("52035889"))]),
            &["customer@example.com"],
        ))
        .await;
        let yomi = by_id(&drafts, "yomi");
        assert!(yomi.would_write.iter().all(|w| w.property != "dealstage"));
        assert!(yomi.warnings.iter().any(|w| w.contains("すでに同じヨミ")));
    }

    #[tokio::test]
    async fn 次回日時が直せないときは原文だけ出す() {
        let (drafts, _) = build_with(one_note_routes(
            &note_html(&[("next_datetime", json!("来週中"))]),
            deal_props(&[]),
            &["customer@example.com"],
        ))
        .await;
        let yomi = by_id(&drafts, "yomi");
        assert!(yomi
            .would_write
            .iter()
            .all(|w| w.property != "date_of_next_action"));
        assert!(yomi.fields[1].proposed.is_none());
        assert!(yomi.fields[1].source.contains("「来週中」（メモの原文）"));
        assert!(yomi.fields[1].source.contains("日付に直せませんでした"));
        assert!(yomi.warnings.iter().any(|w| w.contains("原文「来週中」")));
        let body = by_id(&drafts, "mail").body_text.clone().unwrap_or_default();
        assert!(body.contains("来週中"), "{body}");
    }

    #[tokio::test]
    async fn 別の日の商談のメモでは下書きを作らない() {
        let (drafts, _) = build_with(one_note_routes(
            &note_html(&[]),
            deal_props(&[(HELD_ON, json!("2026-12-14T01:00:00Z"))]),
            &["customer@example.com"],
        ))
        .await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].id, "none");
        assert!(drafts[0].would_write.is_empty() && drafts[0].mail.is_none());
        assert!(drafts[0].warnings[0].contains("この商談（2026-12-14）のメモはありません"));
    }

    #[tokio::test]
    async fn 商談予定日が空なら書く案は出さない() {
        let (drafts, _) = build_with(one_note_routes(
            &note_html(&[]),
            deal_props(&[(HELD_ON, Value::Null)]),
            &["customer@example.com"],
        ))
        .await;
        let yomi = by_id(&drafts, "yomi");
        assert!(yomi.would_write.is_empty());
        assert!(yomi.warnings.iter().any(|w| w.contains("商談予定日が空で")));
    }

    #[tokio::test]
    async fn 過ぎた次回日には注意を添える() {
        let (drafts, _) = build_with(one_note_routes(
            &note_html(&[("next_datetime", json!("12月11日"))]),
            deal_props(&[]),
            &["customer@example.com"],
        ))
        .await;
        let w = by_id(&drafts, "yomi").warnings.join("／");
        assert!(
            w.contains("2026-12-11 は、今日（2026-12-15）より前です"),
            "{w}"
        );
    }

    #[tokio::test]
    async fn 宛先を読めなかったときは無いとは言わない() {
        let mut routes = one_note_routes(&note_html(&[]), deal_props(&[]), &[]);
        for r in routes.iter_mut() {
            if r.0.ends_with("/associations/contacts") {
                r.1 = Value::Null;
            }
        }
        let (drafts, _) = build_with(routes).await;
        let w = by_id(&drafts, "mail").warnings.join("／");
        assert!(w.contains("宛先を読めませんでした"), "{w}");
        assert!(!w.contains("メールがありません"), "{w}");
    }

    #[tokio::test]
    async fn メモが無いときは空のまま理由を出す() {
        let (drafts, _) =
            build_with(vec![deal("900", deal_props(&[])), notes_assoc("900", &[])]).await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].id, "none");
        assert!(drafts[0].fields.is_empty());
        assert!(drafts[0].would_write.is_empty());
        assert!(drafts[0].mail.is_none());
        assert_eq!(
            drafts[0].warnings,
            vec!["取引にメモがありません".to_string()]
        );
    }

    #[tokio::test]
    async fn メモを読めなかったときは読めなかったと出す() {
        let (drafts, _) = build_with(vec![
            deal("900", deal_props(&[])),
            broken("/crm/v4/objects/deals/900/associations/notes".to_string()),
        ])
        .await;
        assert_eq!(drafts.len(), 1);
        assert!(drafts[0].warnings[0].contains("商談メモを読めませんでした"));
        assert!(!drafts[0].warnings[0].contains("ありません"));
    }

    #[tokio::test]
    async fn メモが複数あるときは全部の日時を出す() {
        let older = note_html(&[("next_datetime", json!("再来週火曜"))]);
        let mut routes = vec![
            notes_assoc("900", &["1", "2"]),
            notes_batch(&[
                ("1", &note_html(&[]), "2026-12-09T01:00:00Z"),
                ("2", &older, "2026-11-11T06:00:00Z"),
            ]),
            deal_pipelines(),
            deal("900", deal_props(&[])),
        ];
        routes.extend(contacts("900", &["customer@example.com"]));
        let (drafts, _) = build_with(routes).await;
        for d in &drafts {
            let w = d.warnings.join("／");
            assert!(w.contains("商談メモが 2 件あります"), "{w}");
            assert!(w.contains("2026-11-11 15:00（ID 2）"), "{w}");
        }
        // 使ったのは新しい方
        assert_eq!(by_id(&drafts, "yomi").would_write[1].to, "2026-12-17");
    }

    #[tokio::test]
    async fn 古い版の形は警告に出す() {
        let old = "<p><b>商談日時 2026-12-09 10:00／60分／担当 担当1／顧客 株式会社サンプル物流</b></p>\
<p>募集職種：物流管理</p><p>人数：2名</p><p>募集背景：欠員補充</p><p>いつまでに採用したいか？：3月末までに</p>\
<p>採用手法：Indeed</p><p>反響：月1件ほど</p><p>課題：応募の母数が足りない</p>\
<p>担当者のいいね：<b>〇</b></p><p>費用NGなし（担当者単位）：<b>〇</b></p>\
<p>決済フロー明確（登場人物、手法、期間）：<b>〇</b></p><p>決裁者が明確：<b>〇</b></p>\
<p>現状施策の把握：<b>不明</b></p><p>新たなに検討してる競合情報：<b>不明</b></p>\
<p>次回アクション日時：来週木曜10時</p><p>次回アクション内容：見積書を送る</p>\
<p>提案内容：月額30万円プラン</p><p>懸念：費用が高い</p><p>AI所感：決裁者まで話が進んだ</p>";
        let (drafts, _) = build_with(one_note_routes(old, deal_props(&[]), &[])).await;
        for d in &drafts {
            assert!(
                d.warnings.iter().any(|w| w.contains("古い版の形です")),
                "{:?}",
                d.warnings
            );
        }
        // 読めた項目だけで作る
        assert_eq!(
            by_id(&drafts, "yomi").fields[0].proposed.as_deref(),
            Some("D の候補（Dヨミ：10％（担当者との価値合意））")
        );
        assert!(by_id(&drafts, "mail")
            .warnings
            .iter()
            .any(|w| w.contains("宛先が分かりません")));
    }

    fn note_of(over: &[(&str, Value)]) -> MeetingNote {
        let body = serde_json::to_string(&stage2(over)).unwrap();
        meeting_note::parse_note("1", &body, None).expect("商談メモ")
    }

    #[test]
    fn ヨミの候補は〇の項目から決める() {
        let rules = (YOMI_RULES.default)();
        let key = |p: &Proposal| match p {
            Proposal::Candidate(y) => Some(y.key),
            Proposal::None(_) => None,
        };
        // D 項目も C 項目も全部〇なら C。全部〇でも A・B は出さない
        assert_eq!(key(&propose_yomi(&note_of(&[]), &rules)), Some("C"));
        assert!(rules.get("A").is_none() && rules.get("B").is_none());
        // C 項目が 1 つでも欠ければ D
        let d = note_of(&[(
            "c_genjou",
            json!({"mark": "不明", "naiyou": "", "quote": ""}),
        )]);
        assert_eq!(key(&propose_yomi(&d, &rules)), Some("D"));
        // D 項目が欠ければ案を作らない
        let ng = note_of(&[(
            "d_hiyou_ng_nashi",
            json!({"mark": "×", "naiyou": "高いと言われた", "quote": "高い"}),
        )]);
        assert_eq!(key(&propose_yomi(&ng, &rules)), None);
        // 〇が 1 つも無ければ案を作らない
        let none = note_of(&[
            ("d_iine", json!({"mark": "不明", "naiyou": "", "quote": ""})),
            (
                "d_hiyou_ng_nashi",
                json!({"mark": "不明", "naiyou": "", "quote": ""}),
            ),
            (
                "c_kessai_flow",
                json!({"mark": "不明", "naiyou": "", "quote": ""}),
            ),
            (
                "c_kessaisha",
                json!({"mark": "不明", "naiyou": "", "quote": ""}),
            ),
            (
                "c_genjou",
                json!({"mark": "不明", "naiyou": "", "quote": ""}),
            ),
            (
                "c_kyougou",
                json!({"mark": "不明", "naiyou": "", "quote": ""}),
            ),
        ]);
        assert_eq!(key(&propose_yomi(&none, &rules)), None);
        // 設定を変えれば候補も変わる
        let custom = json!({"B": ["c_kessaisha"], "C": [], "require_any_maru": true});
        assert_eq!(key(&propose_yomi(&note_of(&[]), &custom)), Some("B"));
        // 形が合わない設定は既定に戻る
        assert!(check_yomi_rules(&json!({"A": ["unknown_key"]})).is_err());
        assert!(check_yomi_rules(&json!({"Z": []})).is_err());
        assert!(check_yomi_rules(&json!({"require_any_maru": "yes"})).is_err());
        assert!(check_yomi_rules(&rules).is_ok());
    }

    #[tokio::test]
    async fn 保存した設定と文面を使う() {
        let (hs, _) = spawn(one_note_routes(
            &note_html(&[]),
            deal_props(&[]),
            &["customer@example.com"],
        ))
        .await;
        let mut ctx = DraftCtx::for_test(Some(hs), None);
        let mut stored = BTreeMap::new();
        stored.insert(
            "yomi_rules".to_string(),
            json!({"B": ["c_kessaisha"], "C": [], "require_any_maru": true}),
        );
        stored.insert(
            "mail_templates.meeting_followup".to_string(),
            json!("{会社名}／{提案内容}／{次の約束}"),
        );
        stored.insert(
            "mail_templates.meeting_followup_subject".to_string(),
            json!("{会社名} のご報告"),
        );
        ctx.stored_settings = Arc::new(stored);
        let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
        assert!(by_id(&drafts, "yomi").fields[0]
            .proposed
            .as_deref()
            .is_some_and(|p| p.starts_with("B の候補")));
        let mail = by_id(&drafts, "mail");
        assert_eq!(
            mail.body_text.as_deref(),
            Some("株式会社サンプル物流／月額30万円プラン、6か月契約／見積書を送って部長に説明する")
        );
        assert_eq!(
            mail.mail.as_ref().unwrap().subject,
            "株式会社サンプル物流 のご報告"
        );
    }

    #[test]
    fn 挨拶と宛先の部品() {
        assert_eq!(
            greeting("先方太郎様(総務課長)"),
            ("先方太郎様(総務課長)".to_string(), false)
        );
        assert_eq!(greeting("先方太郎"), ("先方太郎 様".to_string(), false));
        assert_eq!(
            greeting("先方太郎様／先方花子様"),
            ("先方太郎様".to_string(), true)
        );
        assert_eq!(greeting("  "), (String::new(), false));
        let w = When {
            date: NaiveDate::from_ymd_opt(2026, 12, 17),
            how: String::new(),
        };
        assert_eq!(
            next_when_for_mail("来週木曜10時", &w),
            "来週木曜10時（2026-12-17）"
        );
        let w = When {
            date: None,
            how: String::new(),
        };
        assert_eq!(next_when_for_mail("来週中", &w), "来週中");
        assert_eq!(next_when_for_mail(" ", &w), "");
        assert_eq!(
            safe_url("https://example.com/x"),
            Some("https://example.com/x")
        );
        assert_eq!(safe_url("/app/crm"), Some("/app/crm"));
        assert_eq!(safe_url("javascript:alert(1)"), None);
        assert_eq!(stage_label("", &BTreeMap::new()), "（ステージ不明）");
        assert_eq!(
            stage_label("999999999", &BTreeMap::new()),
            "ステージ 999999999"
        );
    }
}
