//! 2-3 前日確認の見張りと、前日の知らせの下書き (J07)。
//!
//! 翌営業日に商談がある BPO の取引で、前確 (前日の確認の電話) がされたかを毎朝見張り、されていないものを担当の
//! 「やること」に出す。顧客あての前日の知らせの下書きと、Slack のチャンネルへのまとめの「はずのもの」を添える。
//! 判定の決まりは `crate::flow::maekaku` (HSA の `maekaku_check.py` と同じ)。
//!
//! 環境の変数 (どれも未設定なら動かない・送らない):
//! - `FLOW_MAEKAKU_SLACK`: Slack のまとめのスイッチ (`off` 既定 / `button` / `auto`)
//! - `FLOW_MAEKAKU_SLACK_TOKEN`: 投稿に使う Bot のトークン。無ければ `TALK_REVIEW_SLACK_BOT_TOKEN`
//! - `FLOW_MAEKAKU_SLACK_CHANNEL`: 投稿先のチャンネル ID (設定 `maekaku.slack_channel` が優先)
//! - `FLOW_MAEKAKU_MODEL`: 判定のモデル (無ければ `CALL_REVIEW_MODEL`、それも無ければ既定)
//! - `MINIMAX_API_KEY` / `MINIMAX_BASE_URL`: 判定に使う MiniMax の鍵と接続先
//!
//! 下書きは読むだけ。HubSpot にも Slack にも顧客にも何も書かない・送らない。
//!
//! 2-0 の 2 段目（押すボタンの口）は、`would_send` 1 件につき [`Drafter::send`] を 1 回だけ呼ぶ。
//! まとめの 1 通を作る朝の周回はまだ無いので、`send` は何も送らず理由を返す
//! （1 取引のボタンから送ると、その日の対象 1 件ごとに投稿が重なるため）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{Datelike, NaiveDate, Timelike, Weekday};
use serde_json::{json, Value};

use super::settings::{check_text, fill, SettingSpec};
use super::switch::Switch;
use super::*;
use crate::crm::talk_review::hs_store::{parse_kept, Kept, TRANSCRIPT_PROP};
use crate::crm::talk_review::judge::MiniMaxJudge;
use crate::flow::detect::parse_hubspot_time;
use crate::flow::maekaku::{self, CallMeta, JudgedCall, Status};
use crate::hubspot::{HubSpotClient, HubSpotRecord};

pub static DRAFTER: Premeeting = Premeeting { judge: None };

pub struct Premeeting {
    /// 判定に使う口。None なら環境の変数から作る (試験では偽物を入れる)
    pub judge: Option<Arc<dyn maekaku::Judge>>,
}

/// Slack のチャンネルへのまとめ (1 日 1 通)。既定は off
static SLACK: Switch = Switch::up_to_auto("FLOW_MAEKAKU_SLACK");

const DEFAULT_MAIL_BODY: &str = "{会社名} 様\n\n\
お世話になっております。{出る人}です。\n\
お打ち合わせの日時について、ご連絡いたします。\n\n\
日時: {日時}\n\
参加 URL: {会議のURL}\n\n\
ご不明点がございましたら、お気軽にお申し付けください。\n\
どうぞよろしくお願いいたします。";

const DEFAULT_MAIL_SUBJECT: &str = "{日時} のお打ち合わせについて（{会社名} 様）";

/// 会議の URL が見つからないときに本文に入れる文 (2-2 と同じ)
const URL_PLACEHOLDER: &str = "会議の URL はここに入ります";

/// これを超えるメールが付いた取引は、会議の URL を読まない (取りこぼしにせず「読まなかった」と出す)
const MAX_EMAILS: usize = 300;
/// 会議の URL を探すメールの件数 (新しい順)
const MAX_EMAILS_SCANNED: usize = 20;

static MAIL_BODY: SettingSpec = SettingSpec {
    key: "mail_templates.premeeting",
    label: "前日の知らせの本文",
    default: || json!(DEFAULT_MAIL_BODY),
    check: check_text,
};
static MAIL_SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.premeeting_subject",
    label: "前日の知らせの件名",
    default: || json!(DEFAULT_MAIL_SUBJECT),
    check: check_text,
};
static SLACK_CHANNEL: SettingSpec = SettingSpec {
    key: "maekaku.slack_channel",
    label: "前確のまとめの投稿先チャンネル",
    default: || json!(""),
    check: check_optional_text,
};
static MAX_CALLS: SettingSpec = SettingSpec {
    key: "maekaku.max_analyze_calls",
    label: "判定する通話の本数 (新しい順)",
    default: || json!(maekaku::DEFAULT_MAX_ANALYZE_CALLS),
    check: check_max_calls,
};
static CUTOFF_MINUTES: SettingSpec = SettingSpec {
    key: "maekaku.cutoff_minutes",
    label: "アポ確定からこの分を過ぎた架電を候補にする",
    default: || json!(maekaku::DEFAULT_CUTOFF_MINUTES),
    check: check_cutoff,
};
static URL_FROM_MAIL: SettingSpec = SettingSpec {
    key: "maekaku.meeting_url_from_email",
    label: "取引に付いた案内メールから会議の URL を読む",
    default: || json!(true),
    check: check_bool,
};

fn check_optional_text(v: &Value) -> Result<(), String> {
    match v.as_str() {
        Some(s) if s.chars().count() <= 200 => Ok(()),
        _ => Err("200 字までの文にしてください".into()),
    }
}

fn check_max_calls(v: &Value) -> Result<(), String> {
    match v.as_u64() {
        Some(n) if (1..=10).contains(&n) => Ok(()),
        _ => Err("1〜10 の整数にしてください".into()),
    }
}

fn check_cutoff(v: &Value) -> Result<(), String> {
    match v.as_u64() {
        Some(n) if n <= 1440 => Ok(()),
        _ => Err("0〜1440 分の整数にしてください".into()),
    }
}

fn check_bool(v: &Value) -> Result<(), String> {
    match v.as_bool() {
        Some(_) => Ok(()),
        _ => Err("true か false にしてください".into()),
    }
}

fn text_of(props: &BTreeMap<String, Option<String>>, name: &str) -> String {
    props
        .get(name)
        .and_then(|v| v.as_deref())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn non_empty(v: Option<&Option<String>>) -> Option<String> {
    v.and_then(|s| s.as_deref())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 通話に残った文字起こし。録音が無い・文字起こしできない印の文は「無い」にする
fn transcript_text(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    match parse_kept(s) {
        Some(Kept::Turns(_)) | None => Some(s.to_string()),
        Some(Kept::Gone) | Some(Kept::Untranscribable) => None,
    }
}

fn call_meta(r: &HubSpotRecord) -> CallMeta {
    let p = &r.properties;
    let duration = p
        .get("hs_call_duration")
        .and_then(|v| v.as_deref())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|ms| (ms / 1000.0) as i64)
        .unwrap_or(0);
    CallMeta {
        id: r.id.clone(),
        at: p
            .get("hs_timestamp")
            .and_then(|v| v.as_deref())
            .and_then(parse_hubspot_time),
        duration_sec: duration,
        memo: text_of(p, "hs_call_body"),
        transcript: transcript_text(p.get(TRANSCRIPT_PROP).and_then(|v| v.as_deref())),
    }
}

fn ja_weekday(d: NaiveDate) -> &'static str {
    match d.weekday() {
        Weekday::Mon => "月",
        Weekday::Tue => "火",
        Weekday::Wed => "水",
        Weekday::Thu => "木",
        Weekday::Fri => "金",
        Weekday::Sat => "土",
        Weekday::Sun => "日",
    }
}

/// 商談の日時を人に見せる形にする (時刻が分かるなら時刻つき)
fn meeting_text(props: &BTreeMap<String, Option<String>>, day: NaiveDate) -> String {
    let date = format!(
        "{}年{}月{}日（{}）",
        day.year(),
        day.month(),
        day.day(),
        ja_weekday(day)
    );
    let at = maekaku::DATE_PROPS.iter().find_map(|p| {
        props
            .get(*p)
            .and_then(|v| v.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(parse_hubspot_time)
    });
    match at {
        Some(t) if t.date_naive() == day && (t.hour() != 0 || t.minute() != 0) => {
            format!("{date}{}:{:02}", t.hour(), t.minute())
        }
        _ => date,
    }
}

/// 資料 (メールの本文) から Zoom の参加 URL を探す。見つからなければ None (推測で埋めない)
fn zoom_join_url(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(i) = rest.find("https://") {
        let tail = &rest[i..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | '、' | '。')
            })
            .unwrap_or(tail.len());
        let cand = tail[..end].replace("&amp;", "&");
        let after = &cand["https://".len()..];
        let (host, path) = after.split_once('/').unwrap_or((after, ""));
        let host = host.to_ascii_lowercase();
        if (host == "zoom.us" || host.ends_with(".zoom.us"))
            && (path.starts_with("j/") || path.starts_with("my/"))
        {
            return Some(
                cand.trim_end_matches(['.', ',', '、', '。', ';'])
                    .to_string(),
            );
        }
        rest = &tail[end..];
    }
    None
}

/// 取引に付いたメールから会議の URL を読む (新しい順)。
/// 戻り値は (見つかった URL とその時刻, 読むときに付いた注意)。`Ok((None, ..))` は「読んだが見つからなかった」
async fn read_meeting_url(
    hs: &HubSpotClient,
    deal_id: &str,
) -> Result<(Option<(String, Option<String>)>, Option<String>), DraftError> {
    let ids = vec![deal_id.to_string()];
    let email_ids = hs
        .batch_association_ids_complete("deals", "emails", &ids)
        .await?
        .remove(deal_id)
        .unwrap_or_default();
    if email_ids.is_empty() {
        return Ok((None, None));
    }
    if email_ids.len() > MAX_EMAILS {
        return Ok((
            None,
            Some(format!(
                "取引に付いたメールが {} 件あるため、会議の URL は読みませんでした",
                email_ids.len()
            )),
        ));
    }
    let recs = hs
        .batch_read(
            "emails",
            &email_ids,
            &[
                "hs_email_text",
                "hs_email_html",
                "hs_timestamp",
                "hs_email_direction",
            ],
        )
        .await?;
    let mut mails: Vec<(
        Option<chrono::DateTime<chrono::FixedOffset>>,
        String,
        Option<String>,
    )> = recs
        .iter()
        .map(|r| {
            let p = &r.properties;
            let at = p
                .get("hs_timestamp")
                .and_then(|v| v.as_deref())
                .and_then(parse_hubspot_time);
            let body = format!(
                "{}\n{}",
                text_of(p, "hs_email_text"),
                text_of(p, "hs_email_html")
            );
            (at, body, non_empty(p.get("hs_email_direction")))
        })
        .collect();
    mails.sort_by(|b, a| a.0.cmp(&b.0));
    for (at, body, direction) in mails.iter().take(MAX_EMAILS_SCANNED) {
        // 案内メールは ours (EMAIL)。先方からのメールに書いてあった URL は使わない
        if direction.as_deref() != Some("EMAIL") {
            continue;
        }
        if let Some(url) = zoom_join_url(body) {
            let when = at.map(|t| t.format("%Y-%m-%d %H:%M").to_string());
            return Ok((Some((url, when)), None));
        }
    }
    Ok((None, None))
}

/// 取引に付いたコンタクトのメール (宛先)
async fn read_contact_emails(hs: &HubSpotClient, deal_id: &str) -> Result<Vec<String>, DraftError> {
    let ids = vec![deal_id.to_string()];
    let contact_ids = hs
        .batch_association_ids_complete("deals", "contacts", &ids)
        .await?
        .remove(deal_id)
        .unwrap_or_default();
    if contact_ids.is_empty() {
        return Ok(vec![]);
    }
    let recs = hs.batch_read("contacts", &contact_ids, &["email"]).await?;
    let set: BTreeSet<String> = recs
        .iter()
        .filter_map(|r| non_empty(r.properties.get("email")))
        .collect();
    Ok(set.into_iter().collect())
}

/// 取引の会社名 (取引に付いた会社の名前)
async fn read_company_name(
    hs: &HubSpotClient,
    deal_id: &str,
) -> Result<Option<String>, DraftError> {
    let ids = vec![deal_id.to_string()];
    let company_ids = hs
        .batch_association_ids_complete("deals", "companies", &ids)
        .await?
        .remove(deal_id)
        .unwrap_or_default();
    if company_ids.is_empty() {
        return Ok(None);
    }
    let recs = hs.batch_read("companies", &company_ids, &["name"]).await?;
    Ok(recs
        .iter()
        .find_map(|r| non_empty(r.properties.get("name"))))
}

async fn read_owner_name(hs: &HubSpotClient, owner_id: &str) -> Option<String> {
    let v = hs.owner_by_id(owner_id, false).await.ok()?;
    let first = v
        .get("firstName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let last = v
        .get("lastName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let name = format!("{first}{last}");
    (!name.is_empty()).then_some(name)
}

/// 判定に使う MiniMax。鍵 (`MINIMAX_API_KEY`) が無ければ None
fn judge_from_env() -> Option<MiniMaxJudge> {
    let text = |k: &str| {
        std::env::var(k)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let base = text("MINIMAX_BASE_URL")
        .unwrap_or_else(|| crate::crm::talk_review::config::DEFAULT_BASE_URL.to_string());
    let model = text("FLOW_MAEKAKU_MODEL")
        .or_else(|| text("CALL_REVIEW_MODEL"))
        .unwrap_or_else(|| crate::crm::talk_review::config::DEFAULT_MODEL.to_string());
    MiniMaxJudge::new(&base, &model)
}

fn setting_u64(ctx: &DraftCtx, spec: &SettingSpec) -> u64 {
    ctx.setting(spec).as_u64().unwrap_or(0)
}

fn setting_text(ctx: &DraftCtx, spec: &SettingSpec) -> String {
    ctx.setting(spec).as_str().unwrap_or("").trim().to_string()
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

fn call_source(j: &JudgedCall) -> FlowDraftSource {
    let when = j.at.map(|t| t.format("%Y-%m-%d %H:%M").to_string());
    let quote = j
        .verdict
        .as_ref()
        .map(|v| v.quote.clone())
        .filter(|q| !q.is_empty());
    FlowDraftSource {
        label: format!("通話 {}（{}）", j.call_id, j.source.label()),
        url: None,
        quote,
        at: when,
    }
}

impl Drafter for Premeeting {
    fn id(&self) -> &'static str {
        "premeeting"
    }

    fn label(&self) -> &'static str {
        "前日の確認（前確）と前日の知らせ"
    }

    fn junctions(&self) -> &'static [&'static str] {
        &["J07"]
    }

    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![
            &MAIL_BODY,
            &MAIL_SUBJECT,
            &SLACK_CHANNEL,
            &MAX_CALLS,
            &CUTOFF_MINUTES,
            &URL_FROM_MAIL,
        ]
    }

    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let hs = ctx.hubspot()?;
            let entered_prop = maekaku::entered_prop();
            let deal_props: Vec<&str> = vec![
                "dealname",
                "pipeline",
                "dealstage",
                "hubspot_owner_id",
                maekaku::DATE_PROPS[0],
                maekaku::DATE_PROPS[1],
                entered_prop.as_str(),
            ];
            let deal = hs.get_object("deals", &task.object_id, &deal_props).await?;
            let props = &deal.properties;

            // 決まりは BPO のアポ日確定の取引だけ (HSA と同じ)
            if text_of(props, "dealstage") != maekaku::APPO_STAGE {
                return Ok(vec![FlowDraft {
                    id: "check".into(),
                    kind: FlowDraftKind::Checklist,
                    title: "前確の判定の対象外".into(),
                    warnings: vec![format!(
                        "この取引は BPO のアポ日確定（{}）ではありません。前確の決まりは BPO のアポ日確定の取引だけに見ます",
                        maekaku::APPO_STAGE
                    )],
                    ..Default::default()
                }]);
            }

            let Some(meeting) = maekaku::meeting_date(props) else {
                return Ok(vec![FlowDraft {
                    id: "check".into(),
                    kind: FlowDraftKind::Checklist,
                    title: "前確の判定ができません".into(),
                    warnings: vec![
                        "商談予定日が読めません（scheduled_business_meeting_date・bpo_23）。記録を確かめてください"
                            .to_string(),
                    ],
                    ..Default::default()
                }]);
            };

            // 通話 (読めなければ判定しない。「架電なし」にしない)
            let call_ids = hs
                .batch_association_ids_complete(
                    "deals",
                    "calls",
                    std::slice::from_ref(&task.object_id),
                )
                .await?
                .remove(&task.object_id)
                .unwrap_or_default();
            let calls: Vec<CallMeta> = if call_ids.is_empty() {
                vec![]
            } else {
                hs.batch_read(
                    "calls",
                    &call_ids,
                    &[
                        "hs_timestamp",
                        "hs_call_duration",
                        "hs_call_body",
                        "hs_call_title",
                        "hs_call_disposition",
                        "hubspot_owner_id",
                        TRANSCRIPT_PROP,
                    ],
                )
                .await?
                .iter()
                .map(call_meta)
                .collect()
            };

            let entered = maekaku::entered_at(props);
            let cutoff = setting_u64(ctx, &CUTOFF_MINUTES) as i64;
            let max_calls = setting_u64(ctx, &MAX_CALLS) as usize;
            let after = maekaku::calls_after_cutoff(entered, &calls, cutoff);
            let judged = if after.is_empty() {
                vec![]
            } else {
                let judge: Option<Arc<dyn maekaku::Judge>> = match &self.judge {
                    Some(j) => Some(j.clone()),
                    None => judge_from_env().map(|j| Arc::new(j) as Arc<dyn maekaku::Judge>),
                };
                maekaku::judge_calls(judge.as_deref(), meeting, &after, max_calls).await
            };
            let outcome = maekaku::decide(entered, &after, &judged);

            let owner_id = text_of(props, "hubspot_owner_id");
            let owner_name = if owner_id.is_empty() {
                None
            } else {
                read_owner_name(hs, &owner_id).await
            };
            let deal_name = {
                let n = text_of(props, "dealname");
                if n.is_empty() {
                    task.title.clone()
                } else {
                    n
                }
            };

            let mut drafts = Vec::new();

            // ---- 1. 判定 ----
            let mut check_warnings: Vec<String> = outcome.failures.clone();
            if outcome.status == Status::Done {
                check_warnings.push(
                    "前確は済んでいます。この「やること」は 1-1 の決まりからは消えません（この下書きで済みと分かります）"
                        .to_string(),
                );
            }
            let latest = match (&outcome.latest_at, outcome.latest_duration_sec) {
                (Some(at), Some(sec)) => Some(format!("{at}（{sec}秒）")),
                _ => None,
            };
            let mut check_sources = vec![FlowDraftSource {
                label: "取引（HubSpot）".into(),
                url: Some(task.hubspot_url.clone()),
                quote: None,
                at: None,
            }];
            check_sources.extend(judged.iter().map(call_source));
            drafts.push(FlowDraft {
                id: "check".into(),
                kind: FlowDraftKind::Checklist,
                title: format!("前確の判定：{}", outcome.status.label()),
                fields: vec![
                    field(
                        "判定",
                        None,
                        Some(outcome.status.label().to_string()),
                        "前確の決まり（HSA の maekaku_check と同じ）",
                    ),
                    field(
                        "商談日",
                        None,
                        Some(meeting_text(props, meeting)),
                        "取引の商談予定日",
                    ),
                    field(
                        "アポ確定以降の架電",
                        None,
                        Some(format!("{} 件", outcome.calls_after)),
                        "アポ日確定に入った時刻 + 30 分以降",
                    ),
                    field("最新の通話", None, latest, "取引に付いた通話の記録"),
                    field(
                        "要点",
                        None,
                        outcome.summary.clone(),
                        "判定した通話の記録（引用は記録にあるものだけ）",
                    ),
                    field(
                        "理由",
                        None,
                        Some(outcome.reason.clone()),
                        "前確の決まり（HSA の maekaku_check と同じ）",
                    ),
                ],
                warnings: check_warnings,
                sources: check_sources,
                ..Default::default()
            });

            // ---- 2. 顧客あての前日の知らせ (表示とコピーだけ) ----
            let mut mail_warnings = Vec::new();
            let emails = match read_contact_emails(hs, &task.object_id).await {
                Ok(v) if v.is_empty() => {
                    mail_warnings.push(
                        "取引に付いたコンタクトのメールが見つかりません（宛先が空です）"
                            .to_string(),
                    );
                    v
                }
                Ok(v) => v,
                Err(_) => {
                    mail_warnings
                        .push("コンタクトのメールを読めませんでした（宛先が空です）".to_string());
                    vec![]
                }
            };
            let company = match read_company_name(hs, &task.object_id).await {
                Ok(v) => v,
                Err(_) => {
                    mail_warnings.push("会社名を読めませんでした".to_string());
                    None
                }
            };
            if owner_name.is_none() {
                mail_warnings.push(
                    "取引の担当者の名前が読めません。本文の {出る人} は手で直してください"
                        .to_string(),
                );
            }
            let mut mail_sources = vec![FlowDraftSource {
                label: "取引（HubSpot）".into(),
                url: Some(task.hubspot_url.clone()),
                quote: None,
                at: None,
            }];
            let url_text = if ctx.setting(&URL_FROM_MAIL).as_bool().unwrap_or(true) {
                match read_meeting_url(hs, &task.object_id).await {
                    Ok((Some((url, at)), _)) => {
                        mail_sources.push(FlowDraftSource {
                            label: "取引に付いた案内メール（Zoom の参加 URL）".into(),
                            url: Some(url.clone()),
                            quote: None,
                            at,
                        });
                        url
                    }
                    Ok((None, note)) => {
                        mail_warnings.push(note.unwrap_or_else(|| {
                            "取引に付いた案内メールに Zoom の参加 URL が見つかりませんでした"
                                .to_string()
                        }));
                        URL_PLACEHOLDER.to_string()
                    }
                    Err(_) => {
                        mail_warnings.push(
                            "取引に付いたメールを読めなかったため、会議の URL を確認できませんでした"
                                .to_string(),
                        );
                        URL_PLACEHOLDER.to_string()
                    }
                }
            } else {
                mail_warnings.push(
                    "会議の URL は取引に付いた案内メールから読みます（設定で止めています）"
                        .to_string(),
                );
                URL_PLACEHOLDER.to_string()
            };

            let when = meeting_text(props, meeting);
            let body_tpl = setting_text(ctx, &MAIL_BODY);
            let subject_tpl = setting_text(ctx, &MAIL_SUBJECT);
            let mut values: Vec<(&str, &str)> =
                vec![("日時", when.as_str()), ("会議のURL", &url_text)];
            if let Some(c) = company.as_deref() {
                values.push(("会社名", c));
            }
            if let Some(p) = owner_name.as_deref() {
                values.push(("出る人", p));
            }
            drafts.push(FlowDraft {
                id: "mail".into(),
                kind: FlowDraftKind::Mail,
                title: "顧客あての前日の知らせ（下書き）".into(),
                body_text: Some(fill(&body_tpl, &values)),
                mail: Some(FlowMail {
                    to: emails,
                    cc: vec![],
                    subject: fill(&subject_tpl, &values),
                }),
                warnings: mail_warnings,
                sources: mail_sources,
                ..Default::default()
            });

            // ---- 3. Slack のチャンネルへのまとめ (1 日 1 通) ----
            let channel = {
                let s = setting_text(ctx, &SLACK_CHANNEL);
                if s.is_empty() {
                    std::env::var("FLOW_MAEKAKU_SLACK_CHANNEL")
                        .ok()
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default()
                } else {
                    s
                }
            };
            let mut slack_warnings = Vec::new();
            if channel.is_empty() {
                slack_warnings.push(
                    "投稿先のチャンネルが設定されていません（設定 maekaku.slack_channel か FLOW_MAEKAKU_SLACK_CHANNEL）"
                        .to_string(),
                );
            }
            let base = match owner_name.as_deref() {
                Some(o) => format!("{deal_name}（担当: {o}）"),
                None => deal_name.clone(),
            };
            drafts.push(FlowDraft {
                id: "slack".into(),
                kind: FlowDraftKind::Notice,
                title: "Slack のチャンネルへのまとめ（1 日 1 通）".into(),
                body_text: Some(format!(
                    "この取引の行:\n{}\n\n{} のまとめ 1 通は、朝の周回が 1 日 1 回まとめて送ります。",
                    outcome.line(&base),
                    meeting.format("%m/%d")
                )),
                would_send: vec![WouldSend {
                    channel: FlowChannel::Slack,
                    to: if channel.is_empty() {
                        "（チャンネル未設定）".to_string()
                    } else {
                        channel.clone()
                    },
                    summary: "前確チェックのまとめ 1 通（この取引の行を含む）".into(),
                    data: json!({
                        "target": meeting.format("%Y-%m-%d").to_string(),
                        "status": outcome.status.key(),
                        "deal_id": task.object_id,
                    }),
                }],
                switch: Some(SLACK.read()),
                warnings: slack_warnings,
                ..Default::default()
            });

            Ok(drafts)
        })
    }

    fn send<'a>(
        &'a self,
        _task: &'a FlowTask,
        _draft: &'a FlowDraft,
        _item: &'a WouldSend,
        _ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, SendOutcome> {
        // 1 取引のボタンから送ると、その日の対象 1 件ごとに投稿が重なる。まとめの 1 通は朝の周回が作る
        Box::pin(async {
            SendOutcome::Failed(
                "まとめの 1 通は、朝の周回（2-0 の 2 段目）が 1 日 1 回まとめて送ります。ここでは送りません"
                    .into(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crm::talk_review::judge::JudgeError;
    use crate::flow::drafts::switch::FlowSwitchMode;
    use crate::flow::{AssigneeSource, FlowObjectType};
    use crate::hubspot::ClientOptions;
    use axum::{extract::Request, http::StatusCode, Router};
    use std::sync::Mutex;
    use std::time::Duration;

    const DEAL_ID: &str = "100";
    const OWNER_ID: &str = "1";

    type Responder = Arc<dyn Fn(&str, &str, &Value) -> Value + Send + Sync>;

    /// 偽 HubSpot。受け取った (メソッド, パス) を記録する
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
            key: "J07:100:2026-12-15T00:00:00+09:00".into(),
            junction: "J07".into(),
            junction_label: "商談の前日の確認".into(),
            step_from: "アポ日が決まった".into(),
            action: "商談の前日の確認（前確）をする".into(),
            assignee_email: None,
            assignee_name: None,
            assignee_missing: false,
            assignee_source: AssigneeSource::DealField,
            has_draft: true,
            object_type: FlowObjectType::Deal,
            object_id: DEAL_ID.into(),
            title: "架空取引".into(),
            started_at: "2026-12-15T00:00:00+09:00".into(),
            due_on: "2026-12-15".into(),
            overdue_days: 0,
            count: None,
            can_mark_done: false,
            hubspot_url: format!("https://app.hubspot.com/contacts/1/record/0-3/{DEAL_ID}"),
            app_url: Some("/app/crm".into()),
        }
    }

    fn deal_props() -> Value {
        let mut props = serde_json::Map::new();
        props.insert("dealname".into(), json!("架空取引"));
        props.insert("pipeline".into(), json!("753186575"));
        props.insert("dealstage".into(), json!(maekaku::APPO_STAGE));
        props.insert("hubspot_owner_id".into(), json!(OWNER_ID));
        props.insert(
            "scheduled_business_meeting_date".into(),
            json!("2026-12-16T05:00:00.000Z"),
        );
        props.insert("bpo_23".into(), json!(""));
        props.insert(maekaku::entered_prop(), json!("2026-12-14T01:00:00.000Z"));
        json!({ "id": DEAL_ID, "properties": Value::Object(props) })
    }

    /// 関連が無いときの応答 (HubSpot は NO_ASSOCIATIONS_FOUND を返す)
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

    fn batch(results: Vec<Value>) -> Value {
        json!({ "results": results })
    }

    /// 読むもの一式。`calls` は取引に付いた通話 (空なら関連なし)
    fn responder(calls: &[Value]) -> Responder {
        let calls = calls.to_vec();
        Arc::new(
            move |method: &str, path: &str, _body: &Value| match (method, path) {
                ("GET", p) if p == format!("/crm/v3/objects/deals/{DEAL_ID}") => deal_props(),
                ("GET", p) if p == format!("/crm/v3/owners/{OWNER_ID}") => {
                    json!({"id": OWNER_ID, "firstName": "担当", "lastName": "一号"})
                }
                ("POST", "/crm/v4/associations/deals/calls/batch/read") => {
                    if calls.is_empty() {
                        no_assoc(DEAL_ID)
                    } else {
                        let ids: Vec<String> = calls
                            .iter()
                            .map(|c| c["id"].as_str().unwrap().to_string())
                            .collect();
                        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
                        assoc(DEAL_ID, &refs)
                    }
                }
                ("POST", "/crm/v3/objects/calls/batch/read") => batch(calls.clone()),
                ("POST", "/crm/v4/associations/deals/contacts/batch/read") => {
                    assoc(DEAL_ID, &["901"])
                }
                ("POST", "/crm/v3/objects/contacts/batch/read") => batch(vec![json!({
                    "id": "901",
                    "properties": {"email": "customer@example.com"}
                })]),
                ("POST", "/crm/v4/associations/deals/companies/batch/read") => {
                    assoc(DEAL_ID, &["801"])
                }
                ("POST", "/crm/v3/objects/companies/batch/read") => batch(vec![json!({
                    "id": "801",
                    "properties": {"name": "架空会社"}
                })]),
                ("POST", "/crm/v4/associations/deals/emails/batch/read") => {
                    assoc(DEAL_ID, &["701"])
                }
                ("POST", "/crm/v3/objects/emails/batch/read") => batch(vec![json!({
                    "id": "701",
                    "properties": {
                        "hs_email_text": "Zoom でお話しします。\n参加 URL: https://example.zoom.us/j/1234567890?pwd=abc&am=1\n",
                        "hs_email_html": "",
                        "hs_timestamp": "2026-12-14T02:00:00.000Z",
                        "hs_email_direction": "EMAIL"
                    }
                })]),
                _ => json!({ "results": [] }),
            },
        )
    }

    fn call(id: &str, at: &str, transcript: Option<&str>, memo: &str) -> Value {
        json!({
            "id": id,
            "properties": {
                "hs_timestamp": at,
                "hs_call_duration": "60000",
                "hs_call_body": memo,
                "hs_call_title": "架電",
                "hs_call_disposition": "CONNECTED",
                "hubspot_owner_id": OWNER_ID,
                "hrhr_transcript": transcript
            }
        })
    }

    /// 決まった答えを返す偽の MiniMax
    struct FakeJudge(Mutex<Vec<Result<Value, JudgeError>>>, Mutex<usize>);

    impl crate::crm::talk_review::judge::Completer for FakeJudge {
        async fn complete(&self, _prompt: &str) -> Result<Value, JudgeError> {
            *self.1.lock().unwrap() += 1;
            let mut q = self.0.lock().unwrap();
            if q.is_empty() {
                return Err(JudgeError::Transient("empty".into()));
            }
            q.remove(0)
        }
    }

    fn no_writes(seen: &Arc<Mutex<Vec<(String, String)>>>) {
        let calls = seen.lock().unwrap();
        for (method, path) in calls.iter() {
            assert_ne!(method, "PATCH", "書き込んではいけません: {path}");
            assert_ne!(method, "DELETE", "消してはいけません: {path}");
            if method == "POST" {
                assert!(
                    path.ends_with("/batch/read") || path.ends_with("/search"),
                    "読む以外の POST: {path}"
                );
            }
        }
    }

    #[tokio::test]
    async fn 獲得架電だけなら未実施_メールとまとめの案が出る() {
        // アポ確定 10:00 (JST) の 10 分後の架電は、獲得架電として候補から外れる
        let (base, seen) = spawn_fake(responder(&[call(
            "501",
            "2026-12-14T01:10:00.000Z",
            None,
            "アポ獲得の架電",
        )]))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts.len(), 3);

        let check = &drafts[0];
        assert_eq!(check.id, "check");
        assert_eq!(check.title, "前確の判定：未実施");
        assert!(check.would_write.is_empty() && check.would_send.is_empty());
        assert!(check.switch.is_none());
        assert_eq!(
            check.fields[0].proposed.as_deref(),
            Some("未実施"),
            "{:?}",
            check.fields
        );
        assert_eq!(
            check.fields[1].proposed.as_deref(),
            Some("2026年12月16日（水）14:00")
        );
        assert_eq!(check.fields[2].proposed.as_deref(), Some("0 件"));
        assert!(
            check.fields[5]
                .proposed
                .as_deref()
                .is_some_and(|r| r.contains("今日中に前確を")),
            "{:?}",
            check.fields
        );

        let mail = &drafts[1];
        assert_eq!(mail.id, "mail");
        let m = mail.mail.as_ref().unwrap();
        assert_eq!(m.to, vec!["customer@example.com".to_string()]);
        assert_eq!(
            m.subject,
            "2026年12月16日（水）14:00 のお打ち合わせについて（架空会社 様）"
        );
        let body = mail.body_text.as_ref().unwrap();
        assert!(body.contains("架空会社 様"), "{body}");
        assert!(body.contains("担当一号です"), "{body}");
        assert!(body.contains("2026年12月16日（水）14:00"), "{body}");
        assert!(
            body.contains("https://example.zoom.us/j/1234567890?pwd=abc&am=1"),
            "{body}"
        );
        assert!(mail.switch.is_none(), "顧客へ送るボタンを作らない");
        assert!(mail.warnings.is_empty(), "{:?}", mail.warnings);

        let slack = &drafts[2];
        assert_eq!(slack.id, "slack");
        assert_eq!(slack.would_send.len(), 1);
        assert_eq!(slack.would_send[0].channel, FlowChannel::Slack);
        assert_eq!(slack.would_send[0].to, "（チャンネル未設定）");
        let sw = slack.switch.as_ref().unwrap();
        assert_eq!(sw.name, "FLOW_MAEKAKU_SLACK");
        assert_eq!(sw.mode, FlowSwitchMode::Off);
        assert!(slack
            .warnings
            .iter()
            .any(|w| w.contains("チャンネルが設定されていません")));

        no_writes(&seen);
    }

    #[tokio::test]
    async fn 本人に伝わった通話なら済み_引用が記録にある() {
        let transcript = "営業: 明日14時のお打ち合わせの確認でお電話しました。\n先方: はい、その時間で大丈夫です。";
        let (base, seen) = spawn_fake(responder(&[call(
            "502",
            "2026-12-15T00:00:00.000Z",
            Some(transcript),
            "",
        )]))
        .await;
        let judge = Arc::new(FakeJudge(
            Mutex::new(vec![Ok(json!({
                "is_maekaku": true,
                "reached_person": true,
                "summary": "明日14時の日時を本人に確認できた",
                "quote": "はい、その時間で大丈夫です"
            }))]),
            Mutex::new(0),
        ));
        let drafter = Premeeting {
            judge: Some(judge.clone()),
        };
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = drafter.build(&task(), &ctx).await.unwrap();

        let check = &drafts[0];
        assert_eq!(check.title, "前確の判定：済み");
        assert_eq!(check.fields[2].proposed.as_deref(), Some("1 件"));
        assert_eq!(
            check.fields[4].proposed.as_deref(),
            Some("明日14時の日時を本人に確認できた")
        );
        assert!(check
            .warnings
            .iter()
            .any(|w| w.contains("前確は済んでいます")));
        let call_src = check
            .sources
            .iter()
            .find(|s| s.label.starts_with("通話 502"))
            .expect("通話の根拠");
        assert_eq!(
            call_src.quote.as_deref(),
            Some("はい、その時間で大丈夫です")
        );
        assert_eq!(call_src.at.as_deref(), Some("2026-12-15 09:00"));
        assert_eq!(*judge.1.lock().unwrap(), 1, "判定は 1 回だけ");

        no_writes(&seen);
    }

    #[tokio::test]
    async fn 引用が記録に無ければ済みにならない() {
        let transcript = "営業: 明日14時のお打ち合わせの確認でお電話しました。\n先方: はい、その時間で大丈夫です。";
        let (base, seen) = spawn_fake(responder(&[call(
            "503",
            "2026-12-15T00:00:00.000Z",
            Some(transcript),
            "",
        )]))
        .await;
        let judge = Arc::new(FakeJudge(
            Mutex::new(vec![Ok(json!({
                "is_maekaku": true,
                "reached_person": true,
                "summary": "確認できた",
                "quote": "記録に無い発言"
            }))]),
            Mutex::new(0),
        ));
        let drafter = Premeeting { judge: Some(judge) };
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = drafter.build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts[0].title, "前確の判定：確かめられない");
        assert!(drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("引用が通話記録に見つかりません")));
        no_writes(&seen);
    }

    #[tokio::test]
    async fn 鍵が無ければ判定せず確かめられないにする() {
        let (base, seen) = spawn_fake(responder(&[call(
            "504",
            "2026-12-15T00:00:00.000Z",
            Some("営業: 確認です\n先方: 大丈夫です"),
            "",
        )]))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        // 判定の口が無い (鍵が無い) とき
        let drafter = Premeeting { judge: None };
        let drafts = drafter.build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts[0].title, "前確の判定：確かめられない");
        assert!(drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("鍵が無いため判定できません")));
        no_writes(&seen);
    }

    #[tokio::test]
    async fn bpoのアポ日確定でなければ判定しない() {
        let (base, seen) = spawn_fake(Arc::new(|method: &str, path: &str, _b: &Value| {
            if method == "GET" && path == format!("/crm/v3/objects/deals/{DEAL_ID}") {
                let mut d = deal_props();
                d["properties"]["dealstage"] = json!("52035886");
                return d;
            }
            json!({ "results": [] })
        }))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].title, "前確の判定の対象外");
        assert!(drafts[0].warnings[0].contains("BPO のアポ日確定"));
        // 通話は読まない
        assert!(!seen
            .lock()
            .unwrap()
            .iter()
            .any(|(_, p)| p.contains("/calls/")));
    }

    #[tokio::test]
    async fn 通話が読めなければ判定しない_未実施にしない() {
        let (base, _seen) = spawn_fake(Arc::new(|method: &str, path: &str, _b: &Value| {
            if method == "GET" && path == format!("/crm/v3/objects/deals/{DEAL_ID}") {
                return deal_props();
            }
            // 関連を読めない
            json!({ "results": [] })
        }))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let err = DRAFTER.build(&task(), &ctx).await.unwrap_err();
        assert!(
            err.0.contains("HubSpot") || err.0.contains("読め"),
            "{}",
            err.0
        );
    }

    #[tokio::test]
    async fn 商談日が読めなければ判定しない() {
        let (base, _seen) = spawn_fake(Arc::new(|method: &str, path: &str, _b: &Value| {
            if method == "GET" && path == format!("/crm/v3/objects/deals/{DEAL_ID}") {
                let mut d = deal_props();
                d["properties"]["scheduled_business_meeting_date"] = json!("");
                d["properties"]["bpo_23"] = json!("いつか");
                return d;
            }
            json!({ "results": [] })
        }))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].title, "前確の判定ができません");
        assert!(drafts[0].warnings[0].contains("商談予定日が読めません"));
    }

    #[test]
    fn メールの本文からzoomの参加urlだけを取る() {
        assert_eq!(
            zoom_join_url("ご案内 https://example.zoom.us/j/123?pwd=x です"),
            Some("https://example.zoom.us/j/123?pwd=x".to_string())
        );
        assert_eq!(
            zoom_join_url("<a href=\"https://us06web.zoom.us/j/999\">参加</a>"),
            Some("https://us06web.zoom.us/j/999".to_string())
        );
        assert_eq!(
            zoom_join_url("https://zoom.us/my/name"),
            Some("https://zoom.us/my/name".to_string())
        );
        // 別のホスト・ほかのページは取らない
        assert_eq!(zoom_join_url("https://example.com/j/123"), None);
        assert_eq!(zoom_join_url("https://zoom.us/pricing"), None);
        assert_eq!(zoom_join_url("参加 URL はありません"), None);
    }

    #[test]
    fn 文字起こしの印の文は記録にしない() {
        assert!(transcript_text(Some("営業: もしもし")).is_some());
        assert!(
            transcript_text(Some("（録音が残っていないため文字起こしはありません）")).is_none()
        );
        assert!(transcript_text(Some(
            "（文字起こしできない通話のため文字起こしはありません）"
        ))
        .is_none());
        assert!(transcript_text(Some("   ")).is_none());
        assert!(transcript_text(None).is_none());
    }
}
