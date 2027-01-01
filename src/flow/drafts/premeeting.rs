//! 2-3 前日確認の見張りと、前日の知らせの下書き (J07)。
//!
//! 翌営業日に商談がある取引に、顧客あての前日の知らせの下書きを添える (BPO のアポ・新規営業のアポの両方)。
//! 本文には、日を変えたいときに選んでもらう候補日 (商談に出る人の Zoom の予定の空き) を入れる。
//! BPO の取引では、前確 (前日の確認の電話) がされたかも判定し、Slack のチャンネルへのまとめの「はずのもの」を出す。
//! 判定の決まりは `crate::flow::maekaku` (HSA の `maekaku_check.py` と同じ)。
//!
//! J06b・J06c がまとまった行 (`fold_into`) では、顧客に送る文を 1 通だけにする (D209)。最初の案内をまだ送って
//! いなければ、`apo_handover` の案内だけを出し、前日の知らせの文は作らない。送った後は前日の知らせだけを出す。
//!
//! 環境の変数 (どれも未設定なら動かない・送らない):
//! - `FLOW_MAEKAKU_SLACK`: Slack のまとめのスイッチ (`off` 既定。`auto` のときだけ、周回が朝と夕方に 1 通ずつ送る)
//! - `FLOW_MAEKAKU_SLACK_TOKEN`: 投稿に使う Bot のトークン。無ければ `TALK_REVIEW_SLACK_BOT_TOKEN`
//! - `FLOW_MAEKAKU_SLACK_CHANNEL`: 投稿先のチャンネル ID (設定 `maekaku.slack_channel` が優先)
//! - `FLOW_MAEKAKU_AI`: 判定に MiniMax を使うか (`off` 既定 / `auto`)。off なら 1 回も呼ばず、通話の記録だけを並べる
//! - `FLOW_MAEKAKU_MODEL`: 判定のモデル (無ければ `CALL_REVIEW_MODEL`、それも無ければ既定)
//! - `MINIMAX_API_KEY` / `MINIMAX_BASE_URL`: 判定に使う MiniMax の鍵と接続先
//!
//! 下書きは読むだけ。HubSpot にも Slack にも顧客にも何も書かない・送らない。
//!
//! 判定は 25 秒で待つのをやめ、裏で続いた結果を次に作るときに使う (`maekaku::JudgeMemory`)。
//! 待っている間もほかの下書きは出す。
//!
//! まとめの 1 通は朝の周回 (`premeeting_morning.rs`) が送る。1 取引のボタンから送ると、その日の対象 1 件ごとに
//! 投稿が重なるので、[`Drafter::send`] は何も送らず理由を返す。

#[path = "premeeting_morning.rs"]
mod morning;
pub use morning::spawn_worker as spawn_morning;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Weekday};
use serde_json::{json, Value};

use super::cs_assigned::{self, ZoomState};
use super::invite_mail::{self, invite_kind, InviteKind};
use super::settings::{check_text, fill, SettingSpec};
use super::switch::{FlowSwitchMode, Switch};
use super::*;
use crate::crm::talk_review::hs_store::{parse_kept, Kept, TRANSCRIPT_PROP};
use crate::crm::talk_review::judge::MiniMaxJudge;
use crate::crm::talk_review::transcript::extract_call_log_id;
use crate::crm::talk_review::zoom::ZoomClient;
use crate::deal_note::link::parse_jikan;
use crate::flow::actions::FlowActionState;
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::maekaku::{
    self, CallMeta, ContentSource, JudgeMemory, JudgedCall, Judging, Status,
};
use crate::flow::rules::CURRENT_STAGE_ENTERED;
use crate::handlers::sales_kpi::ST_APO;
use crate::hubspot::consultant_webhook::owner_display_name;
use crate::hubspot::{HubSpotClient, HubSpotError, HubSpotRecord};

/// リクロジエージェントの「アポ確定」(D197)。前日の知らせは新規営業のアポと同じに作る
const AGENT_APO: &str = "4766327533";

pub static DRAFTER: Premeeting = Premeeting {
    judge: None,
    transcripts: None,
    memory: JudgeMemory::new(),
    judge_limit: maekaku::JUDGE_LIMIT,
    zoom: None,
};

pub struct Premeeting {
    /// 判定に使う口。None なら環境の変数から作る (試験では偽物を入れる)
    pub judge: Option<Arc<dyn maekaku::Judge>>,
    /// 通話の文字起こしを取る口。None なら Zoom (試験では偽物を入れる)
    pub transcripts: Option<Arc<dyn maekaku::Transcripts>>,
    /// 判定の答えの控え
    pub memory: JudgeMemory,
    /// 判定を待つ最長
    pub judge_limit: std::time::Duration,
    /// 商談に出る人の Zoom の予定 (試験で固定する)。None なら読む
    pub zoom: Option<ZoomState>,
}

impl Premeeting {
    /// 判定の口。`FLOW_MAEKAKU_AI` が `auto` でなければ None (MiniMax を呼ばない)
    fn judge(&self) -> Option<Arc<dyn maekaku::Judge>> {
        match &self.judge {
            Some(j) => Some(j.clone()),
            None if AI.mode() == FlowSwitchMode::Auto => {
                judge_from_env().map(|j| Arc::new(j) as Arc<dyn maekaku::Judge>)
            }
            None => None,
        }
    }

    /// 文字起こしを取る口。判定の口を試験で差し替えているときは、環境の変数から作らない
    fn transcripts(&self) -> Option<Arc<dyn maekaku::Transcripts>> {
        /// トークの振り返りとは別に持つ。録音からの起こし直し (MiniMax を別に呼ぶ) はしない
        static ZOOM: LazyLock<Option<Arc<ZoomClient>>> =
            LazyLock::new(ZoomClient::from_env_without_asr);
        match (&self.transcripts, &self.judge) {
            (Some(t), _) => Some(t.clone()),
            (None, Some(_)) => None,
            (None, None) => ZOOM.clone().map(|z| z as Arc<dyn maekaku::Transcripts>),
        }
    }
}

/// Slack のチャンネルへのまとめ (朝と夕方に 1 通ずつ)。既定は off
static SLACK: Switch = Switch::up_to_auto("FLOW_MAEKAKU_SLACK");

/// 判定に AI を使うか。既定は off。周回が先に作るので、開けると人が見なくても呼ぶ
static AI: Switch = Switch::up_to_auto("FLOW_MAEKAKU_AI");
/// AI を使わないときに、根拠に出す通話の記録の長さ
const RECORD_CHARS: usize = 300;

const DEFAULT_MAIL_BODY: &str = "{会社名} 様\n\n\
お世話になっております。{出る人}です。\n\
お打ち合わせの日時について、ご連絡いたします。\n\n\
日時: {日時}\n\
参加 URL: {会議のURL}\n\n\
{日程の変更}\n\n\
ご不明点がございましたら、お気軽にお申し付けください。\n\
どうぞよろしくお願いいたします。";

const DEFAULT_MAIL_SUBJECT: &str = "{日時} のお打ち合わせについて（{会社名} 様）";

/// 会議の URL が見つからないときに本文に入れる文 (2-2 と同じ)
pub(super) const URL_PLACEHOLDER: &str = "会議の URL はここに入ります";

const URL_OFF: &str = "案内メールから会議の URL を読む設定が止まっています";

/// 通話を読むコンタクトの人数 (HSA と同じ)
const MAX_CONTACTS: usize = 5;
/// 商談の時刻 (「14:00」「16時」など自由に書く項目)
pub(super) const TIME_PROP: &str = "jikan";
/// アポ獲得者
const APO_OWNER_PROP: &str = "bpo_26";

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
/// 日を変えたいときの候補日の出し方 (形は初回 MTG の候補日と同じ。`business_days_before` は使わない)
static RESCHEDULE: SettingSpec = SettingSpec {
    key: "premeeting.reschedule_slots",
    label: "前日の知らせに入れる、選び直しの候補日の出し方",
    default: || {
        json!({
            "business_days_before": 0,
            "business_days_after": 10,
            "count": 3,
            "start_times": ["10:00", "14:00", "16:00"],
            "minutes": 60,
            "holidays": []
        })
    },
    check: |v| cs_assigned::parse_slots(v).map(|_| ()),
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
    let body = text_of(p, "hs_call_body");
    CallMeta {
        id: r.id.clone(),
        at: p
            .get("hs_timestamp")
            .and_then(|v| v.as_deref())
            .and_then(parse_hubspot_time),
        duration_sec: duration,
        memo: maekaku::human_memo(&body),
        zoom_log_id: extract_call_log_id(&body),
        to_number: text_of(p, "hs_call_to_number"),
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

/// 商談の日時を人に見せる形にする。商談予定日は日付だけの項目なので、時刻は別の項目 (`jikan`) から読む
fn meeting_text(day: NaiveDate, minutes: Option<i64>) -> String {
    let date = format!(
        "{}年{}月{}日（{}）",
        day.year(),
        day.month(),
        day.day(),
        ja_weekday(day)
    );
    match minutes {
        Some(m) => format!("{date}{}:{:02}", m / 60, m % 60),
        None => date,
    }
}

/// 時刻が読めない・早すぎるときの注意
fn time_warning(raw: &str, minutes: Option<i64>) -> Option<String> {
    match minutes {
        None if raw.is_empty() => {
            Some("商談の時刻が入っていません。本文と件名の日時に時刻を足してください".into())
        }
        None => Some(format!(
            "商談の時刻（{raw}）が読めません。本文と件名の日時に時刻を足してください"
        )),
        Some(m) if m < 7 * 60 => Some(format!(
            "商談の時刻が {}:{:02} です（記録は「{raw}」）。午後の時刻でないか確かめてください",
            m / 60,
            m % 60
        )),
        Some(_) => None,
    }
}

/// 資料 (メールの本文) にある Zoom の参加 URL の全部 (出てきた順)。推測で埋めない。
/// URL のすぐ後ろに続く記号と全角の字 (`:`・`*`・「パスコード」など) は URL に入れない
fn zoom_join_urls(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("https://") {
        let tail = &rest[i..];
        let end = tail
            .find(|c: char| {
                !c.is_ascii_graphic()
                    || matches!(
                        c,
                        '"' | '\''
                            | '<'
                            | '>'
                            | '('
                            | ')'
                            | '['
                            | ']'
                            | '{'
                            | '}'
                            | '*'
                            | '|'
                            | '\\'
                            | '^'
                            | '`'
                    )
            })
            .unwrap_or(tail.len());
        let cand = tail[..end].replace("&amp;", "&");
        // html の本文では、URL の後ろの空白や括弧が実体参照で続くことがある
        let stop = ["&nbsp;", "&#", "&lt;", "&gt;", "&quot;"]
            .iter()
            .filter_map(|e| cand.find(e))
            .min()
            .unwrap_or(cand.len());
        let after = &cand["https://".len()..stop.max("https://".len())];
        let (host, path) = after.split_once('/').unwrap_or((after, ""));
        let host = host.to_ascii_lowercase();
        if (host == "zoom.us" || host.ends_with(".zoom.us"))
            && ["j/", "s/", "my/"].iter().any(|p| path.starts_with(p))
        {
            // 参加 URL の番号とパスコードに `:` は入らない
            let path = path.split(':').next().unwrap_or("");
            // `s/番号` は主催者が開く形。後ろに主催者の鍵が付くことがあるので、番号までにする
            let path = match path.starts_with("s/") {
                true => path.split('?').next().unwrap_or(""),
                false => path,
            };
            let path = path.trim_end_matches(['.', ',', ';', '!', '?', '&']);
            out.push(format!("https://{host}/{path}"));
        }
        rest = &tail[end..];
    }
    out
}

/// メール 1 通から会議の URL を探す文。同じ会議は先に出てきた方を使うので、確かな順に並べる:
/// html のリンク先 → 文字の本文 → html の残り。
/// html で見えている URL は、途中に改行の位置の印 (`<wbr>` など) が入ることがあるので外す
fn mail_text_for_urls(html: &str, text: &str) -> String {
    static HREF: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)href\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("regex")
    });
    static BREAK: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)<wbr\s*/?>|</wbr>|&shy;|&#8203;|&#x200b;|&zerowidthspace;|[\u{00ad}\u{200b}]",
        )
        .expect("regex")
    });
    let links: Vec<&str> = HREF
        .captures_iter(html)
        .filter_map(|c| c.get(1).or(c.get(2)))
        .map(|m| m.as_str())
        .collect();
    format!(
        "{}\n{text}\n{}",
        links.join("\n"),
        BREAK.replace_all(html, "")
    )
}

/// 同じ会議の URL かを比べる形 (`j/番号`。パスワードなどの付き方の違いと `s/番号` は同じ会議とみなす)
fn meeting_key(url: &str) -> String {
    let path = url.split_once("zoom.us/").map_or(url, |(_, p)| p);
    let path = path.split(['?', '#']).next().unwrap_or("");
    let path = path.trim_end_matches('/');
    match path.strip_prefix("s/") {
        Some(number) => format!("j/{number}"),
        None => path.to_string(),
    }
}

/// 送ったメールから読んだ、この商談の案内
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SentInvites {
    /// 案内にあった会議の URL (新しい順、会議ごとに 1 つ)
    pub urls: Vec<FoundUrl>,
    /// 案内らしいが言い切れないメールを、社外へ送った一番新しい時刻
    pub unsure: Option<String>,
}

impl SentInvites {
    /// 案内を送ったとは言えないが、案内らしいメールはあるときの、送った日 (「12/14」)
    pub(super) fn unsure_day(&self) -> Option<String> {
        match newest_outside(&self.urls) {
            Some(_) => None,
            None => self.unsure.as_deref().map(short_day),
        }
    }
}

/// 言い切れないときに出す文
pub(crate) fn unsure_text(day: &str) -> String {
    format!("案内らしいメールを {day} に送っています。日時と URL を確かめてください")
}

/// 案内メールで見つけた会議の URL 1 つ
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FoundUrl {
    pub url: String,
    /// メールの時刻
    pub at: Option<String>,
    /// この URL を社外へ送った一番新しいメール (時刻, 番号)。社内あてだけなら None
    pub outside: Option<(String, String)>,
}

/// 宛先 (To・Cc・Bcc) が社内だけのメールか。宛先が分からなければ社内だけとは言わない
fn only_inside(props: &BTreeMap<String, Option<String>>, domains: &[String]) -> bool {
    let to: Vec<String> = [
        "hs_email_to_email",
        "hs_email_cc_email",
        "hs_email_bcc_email",
    ]
    .iter()
    .flat_map(|k| {
        text_of(props, k)
            .split([';', ',', '\n'])
            .map(|a| a.trim().trim_end_matches('>').to_ascii_lowercase())
            .filter(|a| a.contains('@'))
            .collect::<Vec<_>>()
    })
    .collect();
    !to.is_empty()
        && to.iter().all(|a| {
            let domain = a.rsplit('@').next().unwrap_or("");
            domains
                .iter()
                .any(|d| d.trim().eq_ignore_ascii_case(domain))
        })
}

/// 社外へ送ったメールのうち、一番新しいもの (時刻, 番号)
pub(super) fn newest_outside(found: &[FoundUrl]) -> Option<&(String, String)> {
    found.iter().filter_map(|f| f.outside.as_ref()).max()
}

/// `2026-12-14 11:00` の形の時刻を「12/14」に
pub(super) fn short_day(at: &str) -> String {
    NaiveDate::parse_from_str(at.get(..10).unwrap_or(""), "%Y-%m-%d")
        .map_or_else(|_| at.to_string(), |d| d.format("%-m/%-d").to_string())
}

/// [`read_meeting_urls`] と同じ。まとまった行では部品どうしで 1 回だけ読み、同じ結果を使う
pub(super) async fn folded_meeting_urls(
    ctx: &DraftCtx,
    hs: &HubSpotClient,
    email_ids: Result<Vec<String>, String>,
    entered: Option<DateTime<FixedOffset>>,
    meeting: Option<NaiveDate>,
) -> Result<SentInvites, String> {
    let read = || async {
        let domains = &ctx.state.config.allowed_domains;
        read_meeting_urls(hs, &email_ids?, entered, meeting, domains).await
    };
    if ctx.folded_from.is_none() {
        return read().await;
    }
    ctx.sent_urls.get_or_init(read).await.clone()
}

/// 取引の案内メールを送ったか (まとまった行の題に書く)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InviteSent {
    /// 社外へ送った日 (「12/14」)
    On(String),
    /// 案内らしいが言い切れないメールを送った日
    Unsure(String),
    NotYet,
    /// 読めなかった・多すぎて読んでいない
    Unknown,
}

/// [`invites_sent`] に渡す、取引ごとの (アポ日確定に入った時刻, いまの商談の日)
pub(crate) type InviteFor = (Option<DateTime<FixedOffset>>, Option<NaiveDate>);

/// 取引ごとに、社外へこの商談の案内 (会議の URL の入ったメール) を送ったか。
/// 見分け方は [`read_meeting_urls`] と同じ。周回が使うので、取引をまとめて読む
pub(crate) async fn invites_sent(
    hs: &HubSpotClient,
    deals: &BTreeMap<String, InviteFor>,
    domains: &[String],
) -> BTreeMap<String, InviteSent> {
    let ids: Vec<String> = deals.keys().cloned().collect();
    if ids.is_empty() {
        return BTreeMap::new();
    }
    let read = async {
        let linked = hs
            .batch_association_ids_complete("deals", "emails", &ids)
            .await?;
        let wanted: BTreeSet<String> = (linked.values())
            .filter(|v| v.len() <= MAX_EMAILS)
            .flatten()
            .cloned()
            .collect();
        let heads = read_heads(hs, &wanted.into_iter().collect::<Vec<_>>()).await?;
        let of: BTreeMap<&String, Vec<(DateTime<FixedOffset>, String)>> = (deals.iter())
            .map(|(deal, (entered, _))| {
                let mails = linked.get(deal).map(Vec::as_slice).unwrap_or_default();
                (deal, sent_since(&heads, mails, *entered))
            })
            .collect();
        let wanted: BTreeSet<String> = of.values().flatten().map(|(_, id)| id.clone()).collect();
        let bodies = read_bodies(hs, &wanted.into_iter().collect::<Vec<_>>(), domains).await?;
        Ok::<_, HubSpotError>(
            (deals.iter())
                .map(|(deal, (entered, meeting))| {
                    let mails = linked.get(deal).map_or(0, Vec::len);
                    let sent = match entered {
                        _ if mails == 0 => InviteSent::NotYet,
                        Some(entered) if mails <= MAX_EMAILS => {
                            let found = found_urls(&of[deal], &bodies, *entered, *meeting);
                            match (newest_outside(&found.urls), found.unsure_day()) {
                                (Some((at, _)), _) => InviteSent::On(short_day(at)),
                                (None, Some(day)) => InviteSent::Unsure(day),
                                (None, None) => InviteSent::NotYet,
                            }
                        }
                        _ => InviteSent::Unknown,
                    };
                    (deal.clone(), sent)
                })
                .collect(),
        )
    };
    read.await.unwrap_or_else(|e| {
        tracing::warn!(
            error_kind = e.error_kind(),
            "flow: 案内を送ったかを読めませんでした"
        );
        ids.into_iter()
            .map(|id| (id, InviteSent::Unknown))
            .collect()
    })
}

/// メールの向きと時刻 (番号 → 送ったメールの時刻。先方からのメールは入れない)
async fn read_heads(
    hs: &HubSpotClient,
    ids: &[String],
) -> Result<BTreeMap<String, DateTime<FixedOffset>>, HubSpotError> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(hs
        .batch_read("emails", ids, &["hs_timestamp", "hs_email_direction"])
        .await?
        .iter()
        // 案内メールは ours (EMAIL)。先方からのメールに書いてあった URL は使わない
        .filter(|r| text_of(&r.properties, "hs_email_direction") == "EMAIL")
        .filter_map(|r| {
            let at = parse_hubspot_time(&text_of(&r.properties, "hs_timestamp"))?;
            Some((r.id.clone(), at))
        })
        .collect())
}

/// `entered` の少し前から後に送ったメール (新しい順、[`MAX_EMAILS_SCANNED`] 件まで)
fn sent_since(
    heads: &BTreeMap<String, DateTime<FixedOffset>>,
    mails: &[String],
    entered: Option<DateTime<FixedOffset>>,
) -> Vec<(DateTime<FixedOffset>, String)> {
    let Some(entered) = entered else {
        return vec![];
    };
    let mut sent: Vec<_> = (mails.iter())
        .filter_map(|id| Some((*heads.get(id)?, id.clone())))
        .filter(|(at, _)| *at >= invite_mail::window_start(entered))
        .collect();
    sent.sort_by(|a, b| b.cmp(a));
    sent.truncate(MAX_EMAILS_SCANNED);
    sent
}

/// 送ったメール 1 通
struct SentMail {
    subject: String,
    /// タグを除いた本文 (日付を見る)
    body: String,
    /// 会議の URL を探す文 ([`mail_text_for_urls`])
    url_text: String,
    /// 社内あてだけか
    inside: bool,
}

/// メールの中身 (番号 → …)
async fn read_bodies(
    hs: &HubSpotClient,
    ids: &[String],
    domains: &[String],
) -> Result<BTreeMap<String, SentMail>, HubSpotError> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let props = [
        "hs_email_subject",
        "hs_email_text",
        "hs_email_html",
        "hs_email_to_email",
        "hs_email_cc_email",
        "hs_email_bcc_email",
    ];
    Ok((hs.batch_read("emails", ids, &props).await?.iter())
        .map(|r| {
            let p = &r.properties;
            let (html, text) = (text_of(p, "hs_email_html"), text_of(p, "hs_email_text"));
            let mail = SentMail {
                subject: text_of(p, "hs_email_subject"),
                body: invite_mail::plain_body(&html, &text),
                url_text: mail_text_for_urls(&html, &text),
                inside: only_inside(p, domains),
            };
            (r.id.clone(), mail)
        })
        .collect())
}

/// 取引に付いた案内メールから会議の URL を読む (新しい順、会議ごとに 1 つ)。
/// どのメールを案内とみなすかは [`invite_mail::invite_kind`] (前の日時の URL を混ぜない)。
/// `meeting` はいまの商談の日。
/// `domains` は社内のドメイン (`ALLOWED_DOMAINS`)。
/// `Err` は人に見せる「読まなかった理由」
pub(super) async fn read_meeting_urls(
    hs: &HubSpotClient,
    email_ids: &[String],
    entered: Option<DateTime<FixedOffset>>,
    meeting: Option<NaiveDate>,
    domains: &[String],
) -> Result<SentInvites, String> {
    const UNREAD: &str = "取引に付いたメールを読めなかったため、会議の URL を確認できませんでした";
    if email_ids.is_empty() {
        return Ok(SentInvites::default());
    }
    let Some(entered) = entered else {
        return Err("アポ日確定に入った時刻が読めないため、どの案内メールがこの商談のものか分からず、会議の URL は入れていません".into());
    };
    if email_ids.len() > MAX_EMAILS {
        return Err(format!(
            "取引に付いたメールが {} 件あるため、会議の URL は読みませんでした",
            email_ids.len()
        ));
    }
    // 先に時刻と向きだけを読み、本文は要る分だけ読む
    let unread = |_| UNREAD.to_string();
    let heads = read_heads(hs, email_ids).await.map_err(unread)?;
    let sent = sent_since(&heads, email_ids, Some(entered));
    let ids: Vec<String> = sent.iter().map(|(_, id)| id.clone()).collect();
    let bodies = read_bodies(hs, &ids, domains).await.map_err(unread)?;
    Ok(found_urls(&sent, &bodies, entered, meeting))
}

/// 送ったメール (新しい順) から、会議ごとに 1 つの URL
fn found_urls(
    sent: &[(DateTime<FixedOffset>, String)],
    bodies: &BTreeMap<String, SentMail>,
    entered: DateTime<FixedOffset>,
    meeting: Option<NaiveDate>,
) -> SentInvites {
    let mut out: Vec<FoundUrl> = Vec::new();
    let mut unsure = None;
    for (at, id) in sent {
        let Some(mail) = bodies.get(id) else {
            continue;
        };
        let urls = zoom_join_urls(&mail.url_text);
        let has_url = !urls.is_empty();
        let kind = invite_kind(&mail.subject, &mail.body, has_url, *at, entered, meeting);
        let at = at.format("%Y-%m-%d %H:%M").to_string();
        if kind != InviteKind::Sent {
            if kind == InviteKind::Unsure && !mail.inside && unsure.is_none() {
                unsure = Some(at);
            }
            continue;
        }
        let outside = (!mail.inside).then(|| (at.clone(), id.clone()));
        for url in urls {
            let key = meeting_key(&url);
            match out.iter_mut().find(|f| meeting_key(&f.url) == key) {
                // 新しい方が社内あてなら、社外へ送った古い方の時刻を残す
                Some(f) => {
                    // 主催者が開く形より、参加する形を写す
                    if f.url.contains("zoom.us/s/") && !url.contains("zoom.us/s/") {
                        f.url = url;
                        f.at = Some(at.clone());
                    }
                    if f.outside.is_none() {
                        f.outside = outside.clone();
                    }
                }
                None => out.push(FoundUrl {
                    url,
                    at: Some(at.clone()),
                    outside: outside.clone(),
                }),
            }
        }
    }
    SentInvites { urls: out, unsure }
}

/// 取引に付いた記録の ID。1 ページに収まらないときは続きも読む (途中までの一覧で「無い」と言わない)
async fn linked_ids(
    hs: &HubSpotClient,
    deal_id: &str,
    assoc: &mut BTreeMap<String, (Vec<crate::hubspot::AssociationRef>, bool)>,
    to: &str,
) -> Result<Vec<String>, DraftError> {
    let (refs, more) = assoc.remove(to).unwrap_or_default();
    if !more {
        return Ok(refs.into_iter().map(|r| r.id).collect());
    }
    Ok(hs
        .batch_association_ids_complete("deals", to, &[deal_id.to_string()])
        .await?
        .remove(deal_id)
        .unwrap_or_default())
}

/// 取引とコンタクト (5 人まで) に付いた通話。HubSpot では通話がコンタクトだけに付くことが多い。
/// どこかを読めなければエラーにする (読めないのに「未実施」にしない)
async fn read_calls(
    hs: &HubSpotClient,
    direct: Vec<String>,
    contact_ids: &[String],
) -> Result<Vec<CallMeta>, DraftError> {
    let mut ids: BTreeSet<String> = direct.into_iter().collect();
    let contacts = &contact_ids[..contact_ids.len().min(MAX_CONTACTS)];
    if !contacts.is_empty() {
        ids.extend(
            hs.batch_association_ids_complete("contacts", "calls", contacts)
                .await?
                .into_values()
                .flatten(),
        );
    }
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let ids: Vec<String> = ids.into_iter().collect();
    Ok(hs
        .batch_read(
            "calls",
            &ids,
            &[
                "hs_timestamp",
                "hs_call_duration",
                "hs_call_body",
                "hs_call_to_number",
                TRANSCRIPT_PROP,
            ],
        )
        .await?
        .iter()
        .map(call_meta)
        .collect())
}

/// コンタクトのメール (宛先)
async fn read_contact_emails(
    hs: &HubSpotClient,
    contact_ids: &[String],
) -> Result<Vec<String>, DraftError> {
    if contact_ids.is_empty() {
        return Ok(vec![]);
    }
    let recs = hs.batch_read("contacts", contact_ids, &["email"]).await?;
    let set: BTreeSet<String> = recs
        .iter()
        .filter_map(|r| non_empty(r.properties.get("email")))
        .collect();
    Ok(set.into_iter().collect())
}

/// 会社の名前
async fn read_company_name(
    hs: &HubSpotClient,
    company_ids: &[String],
) -> Result<Option<String>, DraftError> {
    if company_ids.is_empty() {
        return Ok(None);
    }
    let recs = hs.batch_read("companies", company_ids, &["name"]).await?;
    Ok(recs
        .iter()
        .find_map(|r| non_empty(r.properties.get("name"))))
}

pub(super) async fn read_owner_name(hs: &HubSpotClient, owner_id: &str) -> Option<String> {
    read_owner(hs, owner_id).await.0
}

/// 担当者の (名前, メール)
async fn read_owner(hs: &HubSpotClient, owner_id: &str) -> (Option<String>, Option<String>) {
    if owner_id.is_empty() {
        return (None, None);
    }
    let Ok(v) = hs.owner_by_id(owner_id, false).await else {
        return (None, None);
    };
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim();
    let some = |s: String| (!s.is_empty()).then_some(s);
    (
        some(owner_display_name(text("lastName"), text("firstName"))),
        some(text("email").to_string()),
    )
}

/// 日を変えたいときの文と、確かめてほしいこと。候補日は商談の翌営業日から、1 日 1 枠
fn reschedule_text(ctx: &DraftCtx, zoom: &ZoomState, meeting: NaiveDate) -> (String, Vec<String>) {
    let mut spec = cs_assigned::parse_slots(&ctx.setting(&RESCHEDULE)).unwrap_or_default();
    spec.before = 0;
    let cal = cs_assigned::calendar(&spec.holidays);
    let why = match zoom {
        ZoomState::Read(busy) => {
            let from = cal.on_or_after(meeting + Duration::days(1));
            let (slots, mut warnings) = cs_assigned::plan_slots(&spec, &cal, from, busy, ctx.now);
            if !slots.is_empty() {
                warnings.insert(
                    0,
                    "選び直しの候補日は、商談に出る人の Zoom の予定だけで見ています。Zoom に無い予定と重ならないか確かめてください"
                        .into(),
                );
                let list: Vec<String> = slots.iter().map(|s| format!("・{}", s.label())).collect();
                return (
                    format!(
                        "ご都合が合わなくなった場合は、次の日時からご都合のよいものをご返信ください。\n{}",
                        list.join("\n")
                    ),
                    warnings,
                );
            }
            "商談に出る人の Zoom の予定に空きが見つかりません".to_string()
        }
        ZoomState::NoOwner => "商談に出る人が分かりません".to_string(),
        ZoomState::NotConfigured => "Zoom の鍵がありません".to_string(),
        ZoomState::NotUsing => "商談に出る人が Zoom を使っていません".to_string(),
        ZoomState::Failed(m) => m.clone(),
    };
    (
        "ご都合が合わなくなった場合は、このメールへのご返信でご希望の日時をお知らせください。"
            .into(),
        vec![format!("選び直しの候補日は入れていません（{why}）")],
    )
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

/// まとめの投稿先。設定が空なら環境の変数
fn slack_channel(ctx: &DraftCtx) -> String {
    let s = setting_text(ctx, &SLACK_CHANNEL);
    if !s.is_empty() {
        return s;
    }
    std::env::var("FLOW_MAEKAKU_SLACK_CHANNEL")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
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
        ..Default::default()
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
            &RESCHEDULE,
            &SLACK_CHANNEL,
            &morning::SLACK_TIME,
            &morning::EVENING_TIME,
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
            let sales_entered_prop = format!("hs_v2_date_entered_{ST_APO}");
            let deal_props: Vec<&str> = vec![
                "dealname",
                "pipeline",
                "dealstage",
                "hubspot_owner_id",
                maekaku::DATE_PROPS[0],
                maekaku::DATE_PROPS[1],
                entered_prop.as_str(),
                sales_entered_prop.as_str(),
                CURRENT_STAGE_ENTERED,
                TIME_PROP,
                APO_OWNER_PROP,
            ];
            let (deal, mut assoc) = hs
                .get_object_with_associations(
                    "deals",
                    &task.object_id,
                    &deal_props,
                    &["calls", "contacts", "companies", "emails"],
                )
                .await?;
            let props = &deal.properties;

            // 前確の判定は BPO のアポ日確定の取引だけ (HSA と同じ)。前日の知らせは新規営業のアポにも作る
            let is_bpo = text_of(props, "dealstage") == maekaku::APPO_STAGE;
            let is_agent = text_of(props, "dealstage") == AGENT_APO;
            if !is_bpo && !is_agent && text_of(props, "dealstage") != ST_APO {
                return Ok(vec![FlowDraft {
                    id: "check".into(),
                    kind: FlowDraftKind::Checklist,
                    title: "前日の知らせの対象外".into(),
                    warnings: vec!["この取引はもうアポ日確定にありません".to_string()],
                    ..Default::default()
                }]);
            }

            let Some(meeting) = maekaku::meeting_date(props) else {
                return Ok(vec![FlowDraft {
                    id: "check".into(),
                    kind: FlowDraftKind::Checklist,
                    title: "前日の知らせを作れません".into(),
                    warnings: vec![
                        "商談予定日が読めません。HubSpot の取引の商談予定日を確かめてください"
                            .to_string(),
                    ],
                    ..Default::default()
                }]);
            };

            // 通話 (読めなければ判定しない。「架電なし」にしない)
            let id = task.object_id.as_str();
            let contact_ids = linked_ids(hs, id, &mut assoc, "contacts").await?;
            // 2 社以上なら主の会社だけ (決まっていなければ会社名は入れない)
            let (companies, _) = assoc.remove("companies").unwrap_or_default();
            let company_ids: Vec<String> = cs_assigned::main_company(&companies)
                .map(|c| c.id.clone())
                .into_iter()
                .collect();
            let email_ids = linked_ids(hs, id, &mut assoc, "emails").await;
            let calls = if is_bpo {
                let direct = linked_ids(hs, id, &mut assoc, "calls").await?;
                read_calls(hs, direct, &contact_ids).await?
            } else {
                vec![]
            };

            let entered = if is_bpo {
                maekaku::entered_at(props)
            } else if is_agent {
                // ステージごとの日時の項目が HubSpot に無いので、今のステージに入った日時を使う
                parse_hubspot_time(&text_of(props, CURRENT_STAGE_ENTERED))
            } else {
                parse_hubspot_time(&text_of(props, &sales_entered_prop))
            };
            let cutoff = setting_u64(ctx, &CUTOFF_MINUTES) as i64;
            let max_calls = setting_u64(ctx, &MAX_CALLS) as usize;
            let after = maekaku::calls_after_cutoff(entered, &calls, cutoff);
            let untimed = calls.iter().filter(|c| c.at.is_none()).count();
            let judge = self.judge();
            let transcripts = self.transcripts();
            let url_wanted = ctx.setting(&URL_FROM_MAIL).as_bool().unwrap_or(true);
            let owner_id = text_of(props, "hubspot_owner_id");
            // 引き継ぎの前は、担当がアポを取った人のまま。商談に出る人とは限らない (新規営業のアポは担当が出る)
            let still_apo =
                is_bpo && !owner_id.is_empty() && owner_id == text_of(props, APO_OWNER_PROP);

            let raw_time = text_of(props, TIME_PROP);
            let minutes = parse_jikan(&raw_time);

            // 判定を待つ間に、ほかの下書きに要るものを読む
            let (judged, (owner_name, zoom), emails, company, urls) = futures::join!(
                maekaku::judge_calls(
                    Judging {
                        judge: judge.as_ref(),
                        zoom: transcripts.as_ref(),
                        memory: &self.memory,
                        limit: self.judge_limit,
                    },
                    maekaku::Meeting {
                        day: meeting,
                        minutes,
                    },
                    &after,
                    max_calls,
                ),
                async {
                    let (name, email) = read_owner(hs, &owner_id).await;
                    let zoom = match (&self.zoom, email) {
                        _ if still_apo => ZoomState::NoOwner,
                        (Some(z), _) => z.clone(),
                        (None, Some(e)) => cs_assigned::read_zoom(&e, ctx.now).await,
                        (None, None) => ZoomState::NoOwner,
                    };
                    (name, zoom)
                },
                read_contact_emails(hs, &contact_ids),
                async { read_company_name(hs, &company_ids).await },
                async {
                    // まとまった行では、案内を送ったかを見るので、設定に関わらず読む
                    if !url_wanted && ctx.folded_from.is_none() {
                        return Err(URL_OFF.to_string());
                    }
                    let ids = email_ids.map_err(|_| {
                        "取引に付いたメールを読めなかったため、会議の URL を確認できませんでした"
                            .to_string()
                    });
                    folded_meeting_urls(ctx, hs, ids, entered, Some(meeting)).await
                },
            );
            let outcome = maekaku::decide(entered, &after, &judged, untimed);
            let when = meeting_text(meeting, minutes);

            let deal_name = {
                let n = text_of(props, "dealname");
                if n.is_empty() {
                    task.title.clone()
                } else {
                    n
                }
            };

            let mut drafts = Vec::new();

            // ---- 1. 判定 (BPO のアポだけ) ----
            if is_bpo {
                let mut check_warnings: Vec<String> = outcome.failures.clone();
                if outcome.status == Status::Done {
                    check_warnings.push(
                        "前確は済んでいます。この「やること」は商談の日まで一覧に残ります"
                            .to_string(),
                    );
                }
                let memo_only = judged
                    .iter()
                    .filter(|j| j.source == ContentSource::Memo)
                    .count();
                if memo_only > 0 {
                    check_warnings.push(format!(
                        "文字起こしが無いため、通話のメモで判定した通話が {memo_only} 件あります"
                    ));
                }
                let empty = after
                    .iter()
                    .take(max_calls)
                    .filter(|c| judged.iter().all(|j| j.call_id != c.id))
                    .count();
                if empty > 0 {
                    check_warnings.push(format!(
                        "つながっていないか、文字起こしもメモも無いため、判定していない通話が {empty} 件あります"
                    ));
                }
                if untimed > 0 {
                    check_warnings.push(format!(
                        "時刻が読めない通話が {untimed} 件あり、架電の件数に入れていません"
                    ));
                }
                if contact_ids.len() > MAX_CONTACTS {
                    check_warnings.push(format!(
                        "担当者が {} 人付いているため、通話は先頭の {MAX_CONTACTS} 人の分だけを見ました",
                        contact_ids.len()
                    ));
                }
                let latest = match (&outcome.latest_at, outcome.latest_duration_sec) {
                    (Some(at), Some(sec)) => Some(format!("{at}（{sec}秒）")),
                    _ => None,
                };
                let mut check_sources = vec![FlowDraftSource {
                    label: "取引（HubSpot）".into(),
                    url: Some(task.hubspot_url.clone()),
                    ..Default::default()
                }];
                check_sources.extend(judged.iter().map(|j| {
                    let mut s = call_source(j);
                    // AI を使わないときは、人が読んで確かめられるように記録の頭を出す
                    if judge.is_none() {
                        s.quote = after
                            .iter()
                            .find(|c| c.id == j.call_id)
                            .and_then(|c| c.content())
                            .map(|(text, _)| text.chars().take(RECORD_CHARS).collect());
                    }
                    s
                }));
                drafts.push(FlowDraft {
                    id: "check".into(),
                    kind: FlowDraftKind::Checklist,
                    title: format!("前確の判定：{}", outcome.status.label()),
                    fields: vec![
                        field(
                            "判定",
                            None,
                            Some(outcome.status.label().to_string()),
                            "前確の決まり（アポ確定の後の架電と、その記録）",
                        ),
                        field("商談日", None, Some(when.clone()), "取引の商談予定日と時刻"),
                        field(
                            "アポ確定以降の架電",
                            None,
                            Some(format!("{} 件", outcome.calls_after)),
                            &format!(
                                "アポ日確定に入って {cutoff} 分より後の、取引と担当者に付いた通話"
                            ),
                        ),
                        field("最新の通話", None, latest, "取引と担当者に付いた通話の記録"),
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
                            "前確の決まり（アポ確定の後の架電と、その記録）",
                        ),
                    ],
                    warnings: check_warnings,
                    sources: check_sources,
                    ..Default::default()
                });
            }

            // ---- 2. 顧客あての前日の知らせ (表示とコピーだけ) ----
            // まとまった行: 顧客に送る文は 1 通だけ。案内がまだなら、案内 (`apo_handover`) が兼ねる (D209)
            let invited = (urls.as_ref()).map(|u| {
                let sent = newest_outside(&u.urls).map(|(at, _)| short_day(at));
                (sent, u.unsure_day())
            });
            let mut mail_warnings = Vec::new();
            let covered = match (&ctx.folded_from, &invited) {
                (None, _) => None,
                (Some(_), Ok((Some(day), _))) => {
                    mail_warnings.push(format!(
                        "案内らしいメールを {day} に送ってあるので、前日の知らせだけを出しています。日時を変える前の案内や、別の打ち合わせの案内でないか確かめてください"
                    ));
                    None
                }
                (Some(_), Ok((None, Some(day)))) => Some(format!(
                    "{}。前日の知らせの文は出していません。",
                    unsure_text(day)
                )),
                (Some(_), Ok((None, None))) => {
                    Some("案内がまだなので、案内の 1 通で兼ねます。".into())
                }
                (Some(_), Err(_)) => Some(
                    "案内をもう送ったか確かめられないので、案内の 1 通だけを出しています。".into(),
                ),
            };
            let urls = urls.and_then(|u| {
                if url_wanted {
                    Ok(u.urls)
                } else {
                    Err(URL_OFF.into())
                }
            });
            if !is_bpo {
                mail_warnings.push(
                    "前確の電話の判定は BPO のアポだけです。この取引の電話は見ていません"
                        .to_string(),
                );
            }
            let emails = match emails {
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
            let company = match company {
                Ok(Some(c)) => Some(c),
                Ok(None) => {
                    mail_warnings.push(
                        "会社名が分かりません（会社が付いていない・2 社以上あって主の会社が決まっていない・会社名が空、のどれか）。本文と件名の {会社名} は手で直してください"
                            .to_string(),
                    );
                    None
                }
                Err(_) => {
                    mail_warnings.push(
                        "会社名を読めませんでした。本文と件名の {会社名} は手で直してください"
                            .to_string(),
                    );
                    None
                }
            };
            mail_warnings.extend(time_warning(&raw_time, minutes));
            let attendee = owner_name.as_deref().filter(|_| !still_apo);
            if still_apo {
                mail_warnings.push(
                    "取引の担当が、アポを取った人のままです。商談に出る人が決まってから、本文の {出る人} を直してください"
                        .to_string(),
                );
            } else if attendee.is_none() {
                mail_warnings.push(
                    "取引の担当者の名前が読めません。本文の {出る人} は手で直してください"
                        .to_string(),
                );
            }
            let mut mail_sources = vec![FlowDraftSource {
                label: "取引（HubSpot）".into(),
                url: Some(task.hubspot_url.clone()),
                ..Default::default()
            }];
            // この商談の会議を (別の行からでも) 作ってあれば、その URL を使う
            let made_url = minutes
                .and_then(|m| {
                    let at = meeting.and_hms_opt(0, 0, 0)? + Duration::minutes(m);
                    jst().from_local_datetime(&at).single()
                })
                .and_then(|at| ctx.action("apo_handover", &meeting_id("zoom", at)))
                .filter(|a| a.state == FlowActionState::Done && a.result.starts_with("https://"))
                .map(|a| a.result.clone());
            let url_text = match urls {
                _ if made_url.is_some() => made_url.unwrap_or_default(),
                Ok(found) => {
                    mail_sources.extend(found.iter().map(|f| FlowDraftSource {
                        label: "取引に付いた案内メール（Zoom の参加 URL）".into(),
                        url: Some(f.url.clone()),
                        at: f.at.clone(),
                        ..Default::default()
                    }));
                    match found.as_slice() {
                        [] => {
                            mail_warnings.push(
                                "アポ日確定の後に送ったメールに、Zoom の参加 URL が見つかりませんでした"
                                    .to_string(),
                            );
                            URL_PLACEHOLDER.to_string()
                        }
                        [one] => {
                            mail_warnings.push(format!(
                                "会議の URL は案内メールから写しました。{when} の会議か確かめてください"
                            ));
                            one.url.clone()
                        }
                        many => {
                            mail_warnings.push(format!(
                                "案内メールに別々の会議の URL が {} つあります。根拠に並べたので、この商談のものを選んで入れてください",
                                many.len()
                            ));
                            URL_PLACEHOLDER.to_string()
                        }
                    }
                }
                Err(why) => {
                    mail_warnings.push(why);
                    URL_PLACEHOLDER.to_string()
                }
            };

            let (reschedule, slot_warnings) = reschedule_text(ctx, &zoom, meeting);
            mail_warnings.extend(slot_warnings);
            let body_tpl = setting_text(ctx, &MAIL_BODY);
            let subject_tpl = setting_text(ctx, &MAIL_SUBJECT);
            let mut values: Vec<(&str, &str)> = vec![
                ("日時", when.as_str()),
                ("会議のURL", &url_text),
                ("日程の変更", &reschedule),
            ];
            if let Some(c) = company.as_deref() {
                values.push(("会社名", c));
            }
            if let Some(p) = attendee {
                values.push(("出る人", p));
            }
            drafts.push(match covered {
                Some(why) => FlowDraft {
                    id: "mail".into(),
                    kind: FlowDraftKind::Checklist,
                    title: "顧客あての前日の知らせ".into(),
                    body_text: Some(why),
                    ..Default::default()
                },
                None => FlowDraft {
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
                },
            });

            // ---- 3. Slack のチャンネルへのまとめ (1 日 1 通。BPO のアポだけ) ----
            if !is_bpo {
                return Ok(drafts);
            }
            let channel = slack_channel(ctx);
            let mut slack_warnings = Vec::new();
            if channel.is_empty() {
                slack_warnings.push(
                    "投稿先のチャンネルが設定されていません。管理者が設定の「前確のまとめの投稿先チャンネル」に入れてください"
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
                    "この取引の行:\n{}\n\n{} のまとめ 1 通は、朝に 1 日 1 回まとめて送ります。",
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
                "まとめの 1 通は、朝に 1 日 1 回まとめて送ります。ここでは送りません".into(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crm::talk_review::judge::JudgeError;
    use crate::flow::{AssigneeSource, FlowObjectType};
    use crate::hubspot::ClientOptions;
    use axum::{extract::Request, http::StatusCode, Router};
    use std::sync::Mutex;
    use std::time::Duration;

    const DEAL_ID: &str = "100";
    const OWNER_ID: &str = "1";

    pub(super) type Responder = Arc<dyn Fn(&str, &str, &Value) -> Value + Send + Sync>;

    /// 偽 HubSpot。受け取った (メソッド, パス) を記録する
    pub(super) async fn spawn_fake(
        responder: Responder,
    ) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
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

    pub(super) fn client(base: &str) -> Arc<HubSpotClient> {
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
            carried_count: None,
            meeting_on: None,
            ends_on: None,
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
            json!("2026-12-16"),
        );
        props.insert(TIME_PROP.into(), json!("14：00"));
        props.insert("bpo_23".into(), json!(""));
        props.insert(maekaku::entered_prop(), json!("2026-12-14T01:00:00.000Z"));
        json!({
            "id": DEAL_ID,
            "properties": Value::Object(props),
            "associations": {
                "contacts": {"results": [{"id": "901", "type": "deal_to_contact"}]},
                "companies": {"results": [{"id": "801", "type": "deal_to_company"}]},
                "emails": {"results": [{"id": "701", "type": "deal_to_email"}]}
            }
        })
    }

    /// 取引に付いた通話を足す
    fn with_calls(mut deal: Value, calls: &[Value]) -> Value {
        deal["associations"]["calls"] = json!({
            "results": calls.iter().map(|c| json!({"id": c["id"], "type": "deal_to_call"})).collect::<Vec<_>>()
        });
        deal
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

    fn email(id: &str, at: &str, body: &str) -> Value {
        json!({
            "id": id,
            "properties": {
                "hs_email_text": body,
                "hs_email_html": "",
                "hs_timestamp": at,
                "hs_email_direction": "EMAIL"
            }
        })
    }

    fn guide() -> Value {
        email(
            "701",
            "2026-12-14T02:00:00.000Z",
            "Zoom でお話しします。\n参加 URL: https://example.zoom.us/j/1234567890?pwd=abc&am=1\n",
        )
    }

    /// 読むもの一式
    struct World {
        deal: Value,
        /// 取引に付いた通話
        calls: Vec<Value>,
        /// コンタクトだけに付いた通話
        contact_calls: Vec<Value>,
        emails: Vec<Value>,
    }

    fn world(calls: &[Value]) -> World {
        World {
            deal: with_calls(deal_props(), calls),
            calls: calls.to_vec(),
            contact_calls: vec![],
            emails: vec![guide()],
        }
    }

    fn responder(calls: &[Value]) -> Responder {
        serve(world(calls))
    }

    fn serve(w: World) -> Responder {
        let pick = |all: &[Value], body: &Value| {
            let ids: Vec<&str> = body["inputs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x["id"].as_str())
                .collect();
            batch(
                all.iter()
                    .filter(|r| ids.contains(&r["id"].as_str().unwrap()))
                    .cloned()
                    .collect(),
            )
        };
        Arc::new(
            move |method: &str, path: &str, body: &Value| match (method, path) {
                ("GET", p) if p == format!("/crm/v3/objects/deals/{DEAL_ID}") => w.deal.clone(),
                ("GET", p) if p == format!("/crm/v3/owners/{OWNER_ID}") => {
                    json!({"id": OWNER_ID, "firstName": "一号", "lastName": "担当"})
                }
                ("POST", "/crm/v4/associations/contacts/calls/batch/read") => {
                    if w.contact_calls.is_empty() {
                        no_assoc("901")
                    } else {
                        let ids: Vec<&str> = w
                            .contact_calls
                            .iter()
                            .map(|c| c["id"].as_str().unwrap())
                            .collect();
                        assoc("901", &ids)
                    }
                }
                ("POST", "/crm/v3/objects/calls/batch/read") => {
                    let all: Vec<Value> = w.calls.iter().chain(&w.contact_calls).cloned().collect();
                    pick(&all, body)
                }
                ("POST", "/crm/v3/objects/contacts/batch/read") => batch(vec![json!({
                    "id": "901",
                    "properties": {"email": "customer@example.com"}
                })]),
                ("POST", "/crm/v3/objects/companies/batch/read") => batch(vec![json!({
                    "id": "801",
                    "properties": {"name": "架空会社"}
                })]),
                ("POST", "/crm/v3/objects/emails/batch/read") => pick(&w.emails, body),
                _ => json!({ "results": [] }),
            },
        )
    }

    async fn build_with(w: World) -> Vec<FlowDraft> {
        let (base, seen) = spawn_fake(serve(w)).await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = drafter(None).build(&task(), &ctx).await.unwrap();
        no_writes(&seen);
        drafts
    }

    fn drafter(judge: Option<Arc<dyn maekaku::Judge>>) -> Premeeting {
        Premeeting {
            judge,
            transcripts: None,
            memory: JudgeMemory::new(),
            judge_limit: Duration::from_secs(5),
            zoom: Some(ZoomState::NotConfigured),
        }
    }

    fn warned(d: &FlowDraft, text: &str) -> bool {
        d.warnings.iter().any(|w| w.contains(text))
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
        let drafts = drafter(None).build(&task(), &ctx).await.unwrap();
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
        // 1 つだけ見つかった URL は入れるが、確かめてもらう
        assert_eq!(mail.warnings.len(), 2, "{:?}", mail.warnings);
        assert!(warned(
            mail,
            "選び直しの候補日は入れていません（Zoom の鍵がありません）"
        ));
        assert!(body.contains("ご希望の日時をお知らせください"), "{body}");
        assert!(warned(mail, "14:00 の会議か確かめてください"));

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
            Mutex::new(vec![
                Ok(json!({
                    "is_maekaku": true,
                    "talked_to": "本人",
                    "person_line": 1,
                    "told_line": 1,
                    "told_date": "2026-12-16",
                    "told_time": "14:00",
                    "moved": false,
                    "summary": "明日14時の日時を本人に確認できた"
                }));
                2
            ]),
            Mutex::new(0),
        ));
        let drafter = drafter(Some(judge.clone()));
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
            Some("営業: 明日14時のお打ち合わせの確認でお電話しました。")
        );
        assert_eq!(call_src.at.as_deref(), Some("2026-12-15 09:00"));
        assert_eq!(*judge.1.lock().unwrap(), 2, "済みは 2 回読んで決める");

        no_writes(&seen);
    }

    #[tokio::test]
    async fn 根拠の行が記録に無ければ済みにならない() {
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
                "talked_to": "本人",
                "person_line": 2,
                "told_line": 9,
                "moved": false,
                "summary": "確認できた"
            }))]),
            Mutex::new(0),
        ));
        let drafter = drafter(Some(judge));
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = drafter.build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts[0].title, "前確の判定：要確認（判定できず）");
        let why = drafts[0].fields[5].proposed.as_deref().unwrap();
        assert!(why.contains("言い切れません"), "{why}");
        no_writes(&seen);
    }

    #[tokio::test]
    async fn aiを止めていれば判定せず_通話の記録を並べる() {
        let (base, seen) = spawn_fake(responder(&[call(
            "504",
            "2026-12-15T00:00:00.000Z",
            Some("営業: 確認です\n先方: 大丈夫です"),
            "",
        )]))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        // 判定の口が無い (AI を止めている) とき
        let drafter = drafter(None);
        let drafts = drafter.build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts[0].title, "前確の判定：要確認（判定できず）");
        assert!(drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("AI は止めているため")));
        assert!(drafts[0]
            .sources
            .iter()
            .any(|s| s.quote.as_deref().is_some_and(|q| q.contains("確認です"))));
        // 何も設定しなければ呼ばない
        assert_eq!(AI.mode_from(None), FlowSwitchMode::Off);
        no_writes(&seen);
    }

    #[tokio::test]
    async fn アポ日確定でなければ作らない() {
        let mut w = world(&[]);
        w.deal["properties"]["dealstage"] = json!("52035887");
        let drafts = build_with(w).await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].title, "前日の知らせの対象外");
    }

    /// 新規営業のアポ: 前日の知らせだけを作る。電話は読まず、判定もまとめも出さない
    fn sales_world() -> World {
        let mut w = world(&[]);
        let p = &mut w.deal["properties"];
        p["pipeline"] = json!("21724969");
        p["dealstage"] = json!(ST_APO);
        p[maekaku::entered_prop()] = Value::Null;
        p[format!("hs_v2_date_entered_{ST_APO}")] = json!("2026-12-14T01:00:00.000Z");
        // 新規営業は、アポを取った人がそのまま商談に出る
        p[APO_OWNER_PROP] = json!(OWNER_ID);
        w
    }

    #[tokio::test]
    async fn 新規営業のアポは前日の知らせだけを作る() {
        let (base, seen) = spawn_fake(serve(sales_world())).await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let drafts = drafter(None).build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts.len(), 1);
        let d = &drafts[0];
        assert_eq!(d.id, "mail");
        let body = d.body_text.as_ref().unwrap();
        assert!(
            body.contains("https://example.zoom.us/j/1234567890"),
            "{body}"
        );
        assert!(body.contains("担当一号です"), "{body}");
        assert!(warned(d, "前確の電話の判定は BPO のアポだけ"));
        assert!(!warned(d, "アポを取った人のまま"), "{:?}", d.warnings);
        assert!(!seen
            .lock()
            .unwrap()
            .iter()
            .any(|(_, p)| p.contains("calls")));
    }

    /// リクロジエージェントのアポ確定 (D197)。ステージごとの日時の項目が無いので、今のステージに入った日時で見る
    #[tokio::test]
    async fn リクロジエージェントのアポも前日の知らせを作る() {
        let mut w = sales_world();
        let p = &mut w.deal["properties"];
        p["pipeline"] = json!("681393283");
        p["dealstage"] = json!(AGENT_APO);
        p[format!("hs_v2_date_entered_{ST_APO}")] = Value::Null;
        p[CURRENT_STAGE_ENTERED] = json!("2026-12-14T01:00:00.000Z");
        let drafts = build_with(w).await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].id, "mail");
        let body = drafts[0].body_text.as_ref().unwrap();
        assert!(
            body.contains("https://example.zoom.us/j/1234567890"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn 選び直しの候補日は_商談の翌営業日から空いている枠を入れる() {
        // 12/17 (木) の 10:00 は埋まっている
        let busy = cs_assigned::Busy {
            start: DateTime::parse_from_rfc3339("2026-12-17T10:00:00+09:00").unwrap(),
            minutes: Some(60),
            topic: "別の予定".into(),
        };
        let (base, _) = spawn_fake(serve(sales_world())).await;
        let mut ctx = DraftCtx::for_test(Some(client(&base)), None);
        let start = DateTime::parse_from_rfc3339("2026-12-16T14:00:00+09:00").unwrap();
        ctx.actions = vec![crate::flow::actions::FlowActionStatus {
            drafter: "apo_handover".into(),
            draft_id: meeting_id("zoom", start),
            state: FlowActionState::Done,
            by: "fs@example.com".into(),
            at: "2026-12-14T11:00:00+09:00".into(),
            result: "https://example.zoom.us/j/777".into(),
            choice: None,
            choice_label: String::new(),
            settled_by: None,
            settled_at: None,
            can_settle: false,
        }];
        let mut p = drafter(None);
        p.zoom = Some(ZoomState::Read(vec![busy]));
        let d = &p.build(&task(), &ctx).await.unwrap()[0];
        let body = d.body_text.as_ref().unwrap();
        assert!(body.contains("次の日時からご都合のよいもの"), "{body}");
        assert_eq!(body.matches("\n・").count(), 3, "{body}");
        assert!(!body.contains("12月16日（水）10:00"), "{body}");
        assert!(!body.contains("12月17日（木）10:00"), "{body}");
        assert!(!body.contains("別の予定"), "{body}");
        assert!(warned(d, "Zoom の予定だけで見ています"));
        // この商談のために作った会議の URL を、メールの URL より先に使う
        assert!(body.contains("https://example.zoom.us/j/777"), "{body}");
    }

    #[tokio::test]
    async fn 引き継ぎの前と_空きが無いときは候補日を入れず理由を出す() {
        // BPO で担当がアポを取った人のまま: その人の予定で候補日を出さない
        let mut w = world(&[]);
        w.deal["properties"][APO_OWNER_PROP] = json!(OWNER_ID);
        for (w, zoom, why) in [
            (w, ZoomState::Read(vec![]), "商談に出る人が分かりません"),
            (sales_world(), ZoomState::NotUsing, "Zoom を使っていません"),
            (
                sales_world(),
                ZoomState::Failed("予定を読めませんでした".into()),
                "予定を読めませんでした",
            ),
        ] {
            let (base, _) = spawn_fake(serve(w)).await;
            let ctx = DraftCtx::for_test(Some(client(&base)), None);
            let mut p = drafter(None);
            p.zoom = Some(zoom);
            let drafts = p.build(&task(), &ctx).await.unwrap();
            let d = drafts.iter().find(|d| d.id == "mail").unwrap();
            assert!(warned(d, why), "{:?}", d.warnings);
            assert!(d
                .body_text
                .as_ref()
                .unwrap()
                .contains("ご希望の日時をお知らせください"));
        }
    }

    #[tokio::test]
    async fn 通話が読めなければ判定しない_未実施にしない() {
        let (base, _seen) = spawn_fake(Arc::new(|method: &str, path: &str, _b: &Value| {
            if method == "GET" && path == format!("/crm/v3/objects/deals/{DEAL_ID}") {
                return deal_props();
            }
            // 担当者の通話の関連を読めない
            json!({ "results": [] })
        }))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let err = drafter(None).build(&task(), &ctx).await.unwrap_err();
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
        let drafts = drafter(None).build(&task(), &ctx).await.unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].title, "前日の知らせを作れません");
        assert!(drafts[0].warnings[0].contains("商談予定日が読めません"));
    }

    /// 直す前は「未実施」になっていた
    #[tokio::test]
    async fn 担当者だけに付いた通話も見る() {
        let mut w = world(&[]);
        w.contact_calls = vec![call("601", "2026-12-15T00:00:00.000Z", None, "")];
        let d = &build_with(w).await[0];
        assert_eq!(d.title, "前確の判定：確かめられない");
        assert_eq!(d.fields[2].proposed.as_deref(), Some("1 件"));
        assert!(warned(d, "文字起こしもメモも無い"), "{:?}", d.warnings);
    }

    #[tokio::test]
    async fn 取引と担当者の両方に付いた通話は1件に数える() {
        let c = call("602", "2026-12-15T00:00:00.000Z", None, "");
        let mut w = world(std::slice::from_ref(&c));
        w.calls.clear(); // 同じ通話の記録は 1 つ
        w.contact_calls = vec![c];
        let d = &build_with(w).await[0];
        assert_eq!(d.fields[2].proposed.as_deref(), Some("1 件"));
    }

    /// 答えが返らない MiniMax
    struct Stuck;
    impl crate::crm::talk_review::judge::Completer for Stuck {
        async fn complete(&self, _: &str) -> Result<Value, JudgeError> {
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn 判定が返らなくても確かめられないにして_ほかの下書きは出す() {
        let (base, _) = spawn_fake(responder(&[call(
            "603",
            "2026-12-15T00:00:00.000Z",
            Some("営業: 確認です\n先方: 大丈夫です"),
            "",
        )]))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let mut d = drafter(Some(Arc::new(Stuck)));
        d.judge_limit = Duration::from_millis(50);
        let task = task();
        let made = tokio::time::timeout(Duration::from_secs(10), d.build(&task, &ctx)).await;
        let drafts = made.expect("時間内に作る").unwrap();
        assert_eq!(drafts[0].title, "前確の判定：要確認（判定できず）");
        assert!(warned(&drafts[0], "判定に時間がかかっています"));
        assert!(drafts.iter().any(|d| d.id == "mail"));
    }

    #[test]
    fn 周回では先に作らない_判定の待ちは部品の上限より短い() {
        assert!(!DRAFTER.prebuild());
        assert!(DRAFTER.judge_limit <= Duration::from_secs(30));
    }

    #[tokio::test]
    async fn 時刻は時刻の項目から読み_無ければ注意を出す() {
        let drafts = build_with(world(&[])).await;
        let m = drafts[1].mail.as_ref().unwrap();
        assert!(
            m.subject.contains("2026年12月16日（水）14:00"),
            "{}",
            m.subject
        );

        for (raw, text) in [
            ("", "時刻が入っていません"),
            ("午後のどこか", "が読めません"),
            ("13時三十分", "が読めません"),
        ] {
            let mut w = world(&[]);
            w.deal["properties"][TIME_PROP] = json!(raw);
            let drafts = build_with(w).await;
            assert!(warned(&drafts[1], text), "{:?}", drafts[1].warnings);
            let body = drafts[1].body_text.as_ref().unwrap();
            assert!(body.contains("日時: 2026年12月16日（水）\n"), "{body}");
        }
        for raw in [
            "13時30分",
            "13時半",
            "13時30分〜",
            "午後1時30分",
            "１３時３０分",
        ] {
            let mut w = world(&[]);
            w.deal["properties"][TIME_PROP] = json!(raw);
            let drafts = build_with(w).await;
            let subject = &drafts[1].mail.as_ref().unwrap().subject;
            assert!(subject.contains("（水）13:30"), "{raw}: {subject}");
            let body = drafts[1].body_text.as_ref().unwrap();
            assert!(body.contains("（水）13:30"), "{raw}: {body}");
        }
        assert!(time_warning("3時", parse_jikan("3時"))
            .unwrap()
            .contains("午後の時刻でないか"));
    }

    #[tokio::test]
    async fn 前の商談のurlは使わず_2つあれば入れずに並べる() {
        let old = email(
            "702",
            "2026-12-01T02:00:00.000Z",
            "https://example.zoom.us/j/999?pwd=old",
        );
        let ids = |ids: &[&str]| json!({"results": ids.iter().map(|i| json!({"id": i, "type": "deal_to_email"})).collect::<Vec<_>>()});
        // アポ日確定より前のメールだけ
        let mut w = world(&[]);
        w.deal["associations"]["emails"] = ids(&["702"]);
        w.emails = vec![old.clone()];
        let d = &build_with(w).await[1];
        assert!(d.body_text.as_ref().unwrap().contains(URL_PLACEHOLDER));
        assert!(warned(d, "見つかりませんでした"), "{:?}", d.warnings);

        // 後のメールに、別々の会議が 2 つ (同じ会議の書き方違いは 1 つ)
        let mut w = world(&[]);
        w.deal["associations"]["emails"] = ids(&["701", "702", "703", "704"]);
        w.emails = vec![
            guide(),
            old,
            email(
                "703",
                "2026-12-14T03:00:00.000Z",
                "https://example.zoom.us/j/555",
            ),
            email(
                "704",
                "2026-12-14T04:00:00.000Z",
                "https://example.zoom.us/j/1234567890",
            ),
        ];
        let d = &build_with(w).await[1];
        assert!(d.body_text.as_ref().unwrap().contains(URL_PLACEHOLDER));
        assert!(warned(d, "URL が 2 つあります"), "{:?}", d.warnings);
        assert_eq!(
            d.sources
                .iter()
                .filter(|s| s.label.contains("Zoom"))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn 会社が無い_担当がアポを取った人のままなら注意を出す() {
        let mut w = world(&[]);
        w.deal["associations"]["companies"] = json!({"results": []});
        w.deal["properties"][APO_OWNER_PROP] = json!(OWNER_ID);
        let d = &build_with(w).await[1];
        assert!(warned(d, "{会社名} は手で直して"), "{:?}", d.warnings);
        assert!(warned(d, "アポを取った人のまま"), "{:?}", d.warnings);
        assert!(!d.body_text.as_ref().unwrap().contains("一号"));
    }

    #[test]
    fn メールの本文からzoomの参加urlだけを取る() {
        assert_eq!(
            zoom_join_urls("ご案内 https://example.zoom.us/j/123?pwd=x と <a href=\"https://us06web.zoom.us/j/999\">参加</a>"),
            vec![
                "https://example.zoom.us/j/123?pwd=x",
                "https://us06web.zoom.us/j/999"
            ]
        );
        assert_eq!(
            zoom_join_urls("https://zoom.us/my/name"),
            vec!["https://zoom.us/my/name"]
        );
        // 主催者が開く形も同じ会議。後ろに付く鍵は写さない
        let start = zoom_join_urls("https://us06web.zoom.us/s/123?zak=dummy#success");
        assert_eq!(start, ["https://us06web.zoom.us/s/123"]);
        assert_eq!(
            meeting_key(&start[0]),
            meeting_key("https://a.zoom.us/j/123")
        );
        // 別のホスト・ほかのページは取らない
        for none in [
            "https://example.com/j/123",
            "https://zoom.us/pricing",
            "参加 URL はありません",
        ] {
            assert!(zoom_join_urls(none).is_empty(), "{none}");
        }
        assert_eq!(
            meeting_key("https://a.zoom.us/j/1?pwd=x"),
            meeting_key("https://a.zoom.us/j/1/")
        );
    }

    #[test]
    fn 会議のurlの後ろに続く記号と全角の字は落とす() {
        let url = "https://example.zoom.us/j/1234567890?pwd=aB3-x_y.1";
        for after in [
            ":",
            "*",
            "*:",
            ":*",
            "：",
            "：123456",
            "パスコード: 123456",
            ":ミーティング ID",
            "　",
            "」",
            "）",
            "]",
            ".",
            "&nbsp;",
            "&lt;",
            "&#12288;",
        ] {
            assert_eq!(
                zoom_join_urls(&format!("参加 URL: *{url}{after}")),
                vec![url],
                "{after}"
            );
        }
        // 短い形・途中の `&amp;` は変えない
        assert_eq!(
            zoom_join_urls("https://example.zoom.us/j/1?pwd=a&amp;am=1*"),
            vec!["https://example.zoom.us/j/1?pwd=a&am=1"]
        );
    }

    #[test]
    fn htmlの途中で切れたurlを使わない() {
        let url = "https://example.zoom.us/j/1?pwd=abcdef.1";
        for mark in ["<wbr>", "<WBR/>", "<wbr />", "&shy;", "&#8203;", "\u{200b}"] {
            let html = format!("<p>https://example.zoom.us/j/1?pwd=abc{mark}def.1</p>");
            // 文字の本文が無くても、つないで読む
            let got = zoom_join_urls(&mail_text_for_urls(&html, ""));
            assert_eq!(got, [url], "{mark}");
        }
        // 見えている方が別の印で切れていても、リンク先・文字の本文の方が先
        let cut = "<b>https://example.zoom.us/j/1?pwd=abc</b><b>def.1</b>";
        for (html, text) in [
            (format!("{cut}<a href='{url}'>参加</a>"), ""),
            (cut.to_string(), url),
        ] {
            let got = zoom_join_urls(&mail_text_for_urls(&html, text));
            assert_eq!(got[0], url, "{html}");
        }
    }

    /// 文字の側のパスコードが途中で切れていても、html のリンク先を使う
    #[tokio::test]
    async fn 同じ会議のurlはhtmlの側を先に使う() {
        let mut w = world(&[]);
        let mut mail = email(
            "701",
            "2026-12-14T02:00:00.000Z",
            "参加 URL: https://example.zoom.us/j/1234567890?pwd=ab",
        );
        mail["properties"]["hs_email_html"] =
            json!("<a href=\"https://example.zoom.us/j/1234567890?pwd=abcd.1\">参加</a>");
        w.emails = vec![mail];
        let d = &build_with(w).await[1];
        let body = d.body_text.as_ref().unwrap();
        assert!(
            body.contains("参加 URL: https://example.zoom.us/j/1234567890?pwd=abcd.1\n"),
            "{body}"
        );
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

    /// まとまった行では、顧客に送る文を 1 通だけにする (D209)
    #[tokio::test]
    async fn まとまった行では_案内がまだなら前日の知らせの文を出さない() {
        let inside = "a@f-a-c.co.jp";
        for (mails, folded, want) in [
            (vec![], None, None),
            (
                vec![],
                Some("J06b"),
                Some("案内がまだなので、案内の 1 通で兼ねます"),
            ),
            (vec![guide()], Some("J06b"), None),
            // 社内あてだけのメールは、顧客への案内ではない
            (
                vec![{
                    let mut m = guide();
                    m["properties"]["hs_email_to_email"] = json!(inside);
                    m
                }],
                Some("J06c"),
                Some("案内がまだなので"),
            ),
            // 件名は案内らしいが URL が無い
            (
                vec![{
                    let mut m = email("701", "2026-12-14T02:00:00.000Z", "お電話で伺います");
                    m["properties"]["hs_email_subject"] = json!("お打ち合わせのご案内");
                    m
                }],
                Some("J06b"),
                Some("案内らしいメールを 12/14 に送っています。日時と URL を確かめてください"),
            ),
        ] {
            let mut w = world(&[]);
            w.emails = mails;
            let (base, _) = spawn_fake(serve(w)).await;
            let mut ctx = DraftCtx::for_test(Some(client(&base)), None);
            ctx.folded_from = folded.map(String::from);
            let sent = folded.is_some() && want.is_none();
            // 案内の部品と同じ読み取りを使う: 案内と前日の知らせのどちらか 1 通だけになる
            let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
            let mail = drafts.iter().find(|d| d.id == "mail").unwrap();
            match want {
                Some(text) => {
                    assert_eq!(mail.kind, FlowDraftKind::Checklist);
                    assert!(mail.body_text.as_deref().unwrap().contains(text));
                    assert!(mail.mail.is_none());
                }
                None => {
                    assert_eq!(mail.kind, FlowDraftKind::Mail);
                    let w = mail.warnings.iter().any(|w| w.contains("12/14 に送って"));
                    assert_eq!(w, sent, "{:?}", mail.warnings);
                }
            }
            assert!(drafts.iter().any(|d| d.id == "check"), "前確の判定は残す");
        }
    }

    /// 周回は取引をまとめて読む。見分け方は下書きと同じ
    #[tokio::test]
    async fn 案内を送ったかを取引ごとにまとめて見る() {
        let mut inside = guide();
        inside["id"] = json!("702");
        inside["properties"]["hs_email_to_email"] = json!("a@f-a-c.co.jp");
        let mut before = guide();
        before["id"] = json!("703");
        before["properties"]["hs_timestamp"] = json!("2026-12-13T02:00:00.000Z");
        let mails = vec![guide(), inside, before];
        let fake: Responder = Arc::new(move |_: &str, path: &str, body: &Value| match path {
            "/crm/v4/associations/deals/emails/batch/read" => json!({"results": [
                {"from": {"id": "1"}, "to": [{"toObjectId": "701"}, {"toObjectId": "703"}]},
                {"from": {"id": "2"}, "to": [{"toObjectId": "702"}]},
                {"from": {"id": "3"}, "to": [{"toObjectId": "703"}]},
                {"from": {"id": "5"}, "to": [{"toObjectId": "701"}]}
            ], "errors": [{
                "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                "context": {"fromObjectId": ["4"]}
            }]}),
            "/crm/v3/objects/emails/batch/read" => {
                let wanted = body["inputs"].to_string();
                let hit = |m: &&Value| wanted.contains(m["id"].as_str().unwrap());
                batch(mails.iter().filter(hit).cloned().collect())
            }
            _ => json!({}),
        });
        let (base, seen) = spawn_fake(fake).await;
        let entered = parse_hubspot_time("2026-12-14T01:00:00.000Z");
        let meeting = NaiveDate::from_ymd_opt(2026, 12, 16);
        let mut deals: BTreeMap<String, InviteFor> = ["1", "2", "3", "4"]
            .map(|id| (id.to_string(), (entered, meeting)))
            .into();
        deals.insert("5".into(), (None, meeting));
        let domains = ["f-a-c.co.jp".to_string()];
        let got = invites_sent(&client(&base), &deals, &domains).await;
        assert_eq!(got["1"], InviteSent::On("12/14".into()));
        for id in ["2", "4"] {
            assert_eq!(got[id], InviteSent::NotYet, "{id}");
        }
        // 前の日に送った、日の書いていない案内は言い切らない
        assert_eq!(got["3"], InviteSent::Unsure("12/13".into()));
        assert_eq!(got["5"], InviteSent::Unknown);
        assert_eq!(seen.lock().unwrap().len(), 3, "取引の数によらず 3 回");
        // 読めなければ「まだ」と言わない
        let got = invites_sent(&client("http://127.0.0.1:1"), &deals, &domains).await;
        assert!(got.values().all(|s| *s == InviteSent::Unknown));
    }
}
