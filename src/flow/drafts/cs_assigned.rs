//! 2-8 担当決定の知らせ（初回 MTG の候補日つき）の下書きと、初回 MTG の予定日の記録。
//!
//! CS の担当が決まったら（J17b。契約開始日からは J19e・J19d・J19）、顧客あての下書き（担当名・これからの流れ・候補日 3 つ）を作る。
//! 候補日は担当の Zoom の「これからの会議」（ADR-048 と同じ読み方）から、契約開始日の前後 10 営業日（設定）の
//! 空いている枠を 1 日 1 枠で 3 つ（設定）出す。
//!
//! ## 決まり
//! - **顧客へ送る文は表示とコピーだけ**（送るボタンは作らない。人が Gmail などで押す）
//! - 担当のカレンダーに予定を入れない。HubSpot に項目を作らない
//! - 初回 MTG の予定日は HR_HR 側の記録（`flow_records` の `first_mtg_date`）を出すだけ。入れる欄・会議・案内の文は
//!   `first_meeting`（6-2）にまとめてある
//! - **空いている枠は Zoom の予定だけで見ている**。社内の会議など、Zoom に無い予定は分からないので、
//!   必ず画面にそう出す。Zoom を読めない日は候補を出さず、そう書く
//! - 材料が無い・読めないときは空のまま「無い」「読めなかった」を分けて warnings に出す。推測で埋めない
//!
//! ## 仮で決めたこと（設定で変えられる）
//! - 候補は 1 日 1 枠（その日で一番早い空いている開始時刻）。3 つは別の日になる
//! - 開始時刻の候補は 10:00 / 14:00 / 16:00、長さは 60 分（設定 `first_mtg_slots`）
//! - 長さ（`duration`）が読めない Zoom の予定がある日は、その日全体を候補から外す
//! - 休みは既定の決まりの表（`default_rules.json` の `holidays`）に、設定の `holidays` を足したもの
//!   （管理画面で決まりの表の休みを変えても、この下書きには既定の表の休みが入る）

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime, TimeZone};
use serde_json::{json, Value};

use super::super::detect::{jst, parse_hubspot_time, BusinessCalendar};
use super::super::records::FIRST_MTG_DATE;
use super::super::rules::FlowConfig;
use super::settings::{check_text, fill, SettingSpec};
use super::*;
use crate::crm::talk_review::zoom::ZoomClient;
use crate::hubspot::deep_link;
use crate::hubspot::{AssociationRef, RecordType};

/// 候補日の出し方（`first_mtg_slots`）。
pub static SLOTS: SettingSpec = SettingSpec {
    key: "first_mtg_slots",
    label: "初回 MTG の候補日の出し方",
    default: || {
        json!({
            "business_days_before": 10,
            "business_days_after": 10,
            "count": 3,
            "start_times": ["10:00", "14:00", "16:00"],
            "minutes": 60,
            "holidays": []
        })
    },
    check: |v| parse_slots(v).map(|_| ()),
};

/// 知らせの件名（`mail_templates.cs_assigned_subject`）。`{会社名}` `{担当}` が使える。
pub static MAIL_SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.cs_assigned_subject",
    label: "担当決定の知らせの件名",
    default: || json!("{会社名} 担当のご挨拶と初回お打ち合わせのご希望日"),
    check: check_text,
};

/// 知らせの本文（`mail_templates.cs_assigned`）。
/// `{会社名}` `{担当}` `{契約開始日}` `{候補日}` が使える（値の無い `{名前}` はそのまま残す）。
pub static MAIL_BODY: SettingSpec = SettingSpec {
    key: "mail_templates.cs_assigned",
    label: "担当決定の知らせの文面",
    default: || {
        json!(
            "{会社名} 御中\n\
             \n\
             お世話になっております。{担当} です。\n\
             \n\
             このたびは、{担当} が貴社の採用支援を担当させていただくこととなりました。\n\
             契約開始日は {契約開始日} です。どうぞよろしくお願いいたします。\n\
             \n\
             初回のお打ち合わせにつきまして、下記の候補日をご提示いたします。\n\
             これからの流れ（原稿のご提案や掲載までのスケジュール）は、お打ち合わせにてご案内いたします。\n\
             \n\
             {候補日}\n\
             \n\
             ご都合のよい日時がございましたら、このメールへのご返信にてお知らせいただけますと幸いです。"
        )
    },
    check: check_text,
};

pub static DRAFTER: CsAssigned = CsAssigned;

pub struct CsAssigned;

impl Drafter for CsAssigned {
    fn id(&self) -> &'static str {
        "cs_assigned"
    }
    fn label(&self) -> &'static str {
        "担当決定の知らせと初回 MTG の候補日"
    }
    fn junctions(&self) -> &'static [&'static str] {
        // 契約開始日から J17b は J19e・J19 に譲って消えるので、そちらの行にも付ける。
        // J19d は予定日が入った後の行。日を変えるときに使う
        &["J17b", "J19e", "J19d", "J19"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&SLOTS, &MAIL_SUBJECT, &MAIL_BODY]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != super::super::FlowObjectType::Deal || task.object_id.is_empty() {
                return Err(DraftError(
                    "この下書きは取引の「やること」にだけ出せます".into(),
                ));
            }
            let settings = resolve(ctx);
            let hubspot = ctx.hubspot()?;
            let (deal, assoc) = hubspot
                .get_object_with_associations(
                    "deals",
                    &task.object_id,
                    &["consultant", "contract_start_date", "dealname"],
                    &["contacts", "companies"],
                )
                .await?;
            let prop = |name: &str| {
                deal.properties
                    .get(name)
                    .cloned()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let consultant_id = prop("consultant");
            let contract_start = prop("contract_start_date").and_then(|v| parse_day(&v));
            let company = first_company(hubspot, &assoc).await?;
            let (contacts, contacts_truncated) = contact_emails(hubspot, &assoc).await?;
            let (owner_name, owner_email) = match consultant_id.as_deref() {
                Some(id) => match hubspot.owner_by_id(id, false).await {
                    Ok(v) => (owner_name_of(&v), v["email"].as_str().map(str::to_string)),
                    Err(HubSpotError::NotFound) => (None, None),
                    Err(e) => return Err(e.into()),
                },
                None => (None, None),
            };
            let zoom = match owner_email.as_deref() {
                Some(email) => read_zoom(email, ctx.now).await,
                None => ZoomState::NoOwner,
            };
            let input = Inputs {
                consultant_id,
                contract_start,
                company,
                contacts,
                contacts_truncated,
                owner_name,
                zoom,
                record: ctx
                    .records
                    .iter()
                    .find(|r| r.kind == FIRST_MTG_DATE && r.sub_id.is_empty())
                    .cloned(),
                records_unread: ctx.unread,
                now: ctx.now,
            };
            Ok(assemble(task, &input, &settings))
        })
    }
}

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

/// 候補日の出し方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotSpec {
    /// 契約開始日の何営業日前から
    pub before: u32,
    /// 契約開始日の何営業日後まで
    pub after: u32,
    /// 出す候補の数
    pub count: usize,
    /// 開始時刻の候補（その日で一番早い空いているものを選ぶ）
    pub start_times: Vec<NaiveTime>,
    /// 1 枠の長さ（分）
    pub minutes: u32,
    /// 追加の休み（`YYYY-MM-DD` か `MM-DD`）
    pub holidays: Vec<String>,
}

impl Default for SlotSpec {
    fn default() -> Self {
        SlotSpec {
            before: 10,
            after: 10,
            count: 3,
            start_times: vec![
                NaiveTime::from_hms_opt(10, 0, 0).expect("10:00"),
                NaiveTime::from_hms_opt(14, 0, 0).expect("14:00"),
                NaiveTime::from_hms_opt(16, 0, 0).expect("16:00"),
            ],
            minutes: 60,
            holidays: Vec::new(),
        }
    }
}

const SLOT_KEYS: [&str; 6] = [
    "business_days_before",
    "business_days_after",
    "count",
    "start_times",
    "minutes",
    "holidays",
];

fn parse_clock(s: &str) -> Option<NaiveTime> {
    let (h, m) = s.trim().split_once(':')?;
    NaiveTime::from_hms_opt(h.parse().ok()?, m.parse().ok()?, 0)
}

enum Holiday {
    Day(NaiveDate),
    Yearly(u32, u32),
}

/// 休みの日の読み方（決まりの表と同じ: `YYYY-MM-DD` はその日だけ、`MM-DD` は毎年）
fn parse_holiday(s: &str) -> Option<Holiday> {
    let s = s.trim();
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Some(Holiday::Day(d));
    }
    let (m, d) = s.split_once('-')?;
    let (m, d): (u32, u32) = (m.parse().ok()?, d.parse().ok()?);
    NaiveDate::from_ymd_opt(2028, m, d).map(|_| Holiday::Yearly(m, d))
}

/// 設定の値を読む。書いていない項目は既定の値。形が違えば理由（人に見せる文）を返す。
pub fn parse_slots(v: &Value) -> Result<SlotSpec, String> {
    let obj = v
        .as_object()
        .ok_or("候補日の出し方は次の項目を持つオブジェクトで書いてください")?;
    if let Some(unknown) = obj.keys().find(|k| !SLOT_KEYS.contains(&k.as_str())) {
        return Err(format!("未知の項目「{unknown}」があります"));
    }
    let default = SlotSpec::default();
    let number = |key: &str, min: u64, max: u64, fallback: u64| -> Result<u64, String> {
        match obj.get(key) {
            None => Ok(fallback),
            Some(v) => v
                .as_u64()
                .filter(|n| *n >= min && *n <= max)
                .ok_or_else(|| format!("{key} は {min}〜{max} の整数にしてください")),
        }
    };
    let before = number("business_days_before", 0, 60, default.before as u64)? as u32;
    let after = number("business_days_after", 0, 60, default.after as u64)? as u32;
    let count = number("count", 1, 10, default.count as u64)? as usize;
    let minutes = number("minutes", 15, 240, default.minutes as u64)? as u32;
    let start_times = match obj.get("start_times") {
        None => default.start_times.clone(),
        Some(v) => {
            let times = v
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= 10)
                .ok_or("start_times は 1〜10 個の時刻（HH:MM）にしてください")?;
            let mut out = Vec::with_capacity(times.len());
            for t in times {
                let s = t
                    .as_str()
                    .ok_or("start_times は文字列（HH:MM）で書いてください")?;
                out.push(
                    parse_clock(s)
                        .ok_or_else(|| format!("時刻「{s}」は HH:MM で書いてください"))?,
                );
            }
            out
        }
    };
    let holidays = match obj.get("holidays") {
        None => Vec::new(),
        Some(v) => v
            .as_array()
            .ok_or("holidays は一覧にしてください")?
            .iter()
            .map(|h| {
                h.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| "holidays は文字列で書いてください".to_string())
            })
            .collect::<Result<Vec<String>, String>>()?,
    };
    for h in &holidays {
        if parse_holiday(h).is_none() {
            return Err(format!(
                "休みの日「{h}」は YYYY-MM-DD か MM-DD で書いてください"
            ));
        }
    }
    Ok(SlotSpec {
        before,
        after,
        count,
        start_times,
        minutes,
        holidays,
    })
}

/// 設定の今の値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub slots: SlotSpec,
    pub subject: String,
    pub body: String,
}

pub fn resolve(ctx: &DraftCtx) -> Resolved {
    Resolved {
        slots: parse_slots(&ctx.setting(&SLOTS)).unwrap_or_default(),
        subject: ctx
            .setting(&MAIL_SUBJECT)
            .as_str()
            .unwrap_or_default()
            .to_string(),
        body: ctx
            .setting(&MAIL_BODY)
            .as_str()
            .unwrap_or_default()
            .to_string(),
    }
}

/// 営業日の暦。既定の決まりの表の休みに、設定の休みを足す。
pub fn calendar(extra: &[String]) -> BusinessCalendar {
    let (mut days, mut yearly) = FlowConfig::default_rules().holiday_set();
    for h in extra {
        match parse_holiday(h) {
            Some(Holiday::Day(d)) => {
                days.insert(d);
            }
            Some(Holiday::Yearly(m, d)) => {
                yearly.insert((m, d));
            }
            None => {}
        }
    }
    BusinessCalendar::new(days, yearly)
}

// ---------------------------------------------------------------------------
// Zoom の予定（読むだけ。ADR-048 の「これからの会議」と同じ読み方）
// ---------------------------------------------------------------------------

/// Zoom の予定 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy {
    pub start: DateTime<FixedOffset>,
    /// 会議の長さ（分）。読めなければ None（その日全体を候補から外す）
    pub minutes: Option<u32>,
    pub topic: String,
}

/// 担当の Zoom の予定を読んだ結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoomState {
    /// 取引の担当（consultant）か、担当者のメールが読めなかった
    NoOwner,
    /// Zoom の設定（環境変数）が無い
    NotConfigured,
    /// 担当が Zoom を使っていない（404）
    NotUsing,
    /// 読もうとして読めなかった（理由の文は人に見せる）
    Failed(String),
    /// 読めた
    Read(Vec<Busy>),
}

/// 見る先の日数（ADR-048 と同じ）
const ZOOM_HORIZON_DAYS: i64 = 60;
/// 読むページ数の上限（ADR-048 と同じ）
const ZOOM_MAX_PAGES: usize = 10;

/// Zoom の「これからの会議」の 1 ページから、日時のある会議を取り出す。
/// 日時の無い定期の会議は数えない。今日の会議は、始まった後も残す（ADR-048 と同じ）。
pub fn busy_from_page(v: &Value, now: DateTime<FixedOffset>) -> Vec<Busy> {
    let now = now.with_timezone(&jst());
    let today = now.date_naive();
    let horizon = now + Duration::days(ZOOM_HORIZON_DAYS);
    let mut out = Vec::new();
    for m in v["meetings"].as_array().into_iter().flatten() {
        let Some(start) = m["start_time"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        else {
            continue;
        };
        let start = start.with_timezone(&jst());
        if start.date_naive() < today || start > horizon {
            continue;
        }
        out.push(Busy {
            start,
            minutes: m["duration"]
                .as_u64()
                .filter(|d| *d > 0 && *d <= 24 * 60)
                .map(|d| d as u32),
            topic: m["topic"].as_str().unwrap_or("").to_string(),
        });
    }
    out
}

/// 応答の状態から続けるかを決める。`Err` はそこで終わる理由。
fn zoom_status(status: u16) -> Result<(), ZoomState> {
    match status {
        200 => Ok(()),
        404 => Err(ZoomState::NotUsing),
        other => Err(ZoomState::Failed(format!("Zoom が {other} を返しました"))),
    }
}

/// 担当 1 人の Zoom の「これからの会議」（`GET /users/{メール}/meetings?type=upcoming`）。
pub(super) async fn read_zoom(email: &str, now: DateTime<FixedOffset>) -> ZoomState {
    let Some(zoom) = ZoomClient::from_env() else {
        return ZoomState::NotConfigured;
    };
    let mut out = Vec::new();
    let mut token = String::new();
    for page in 0..ZOOM_MAX_PAGES {
        let mut path = format!(
            "/users/{}/meetings?type=upcoming&page_size=300",
            urlencoding::encode(email)
        );
        if !token.is_empty() {
            path.push_str(&format!("&next_page_token={}", urlencoding::encode(&token)));
        }
        match zoom.get_v2(&path).await {
            Ok((status, v)) => {
                if let Err(state) = zoom_status(status) {
                    return state;
                }
                out.extend(busy_from_page(&v, now));
                token = v["next_page_token"].as_str().unwrap_or("").to_string();
                if token.is_empty() {
                    break;
                }
                if page + 1 == ZOOM_MAX_PAGES {
                    // 読み切れなかった予定があるので、空いている枠を決めない
                    return ZoomState::Failed(format!(
                        "Zoom の予定が多く、{ZOOM_MAX_PAGES} ページで読み切れませんでした"
                    ));
                }
            }
            Err(_) => return ZoomState::Failed("Zoom に一時的につながりませんでした".into()),
        }
    }
    ZoomState::Read(out)
}

// ---------------------------------------------------------------------------
// 候補日（純粋）
// ---------------------------------------------------------------------------

/// 候補 1 枠。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub day: NaiveDate,
    pub start: NaiveTime,
    pub minutes: u32,
}

impl Slot {
    /// 「2026年12月22日（火）10:00〜11:00」。終わりの時刻が翌日になるときは日付も添える。
    pub fn label(&self) -> String {
        let weekday = ["月", "火", "水", "木", "金", "土", "日"]
            [self.day.weekday().num_days_from_monday() as usize];
        let start = self.day.and_time(self.start);
        let end = start + Duration::minutes(self.minutes as i64);
        let end_text = if end.date() == start.date() {
            end.format("%H:%M").to_string()
        } else {
            end.format("%m月%d日 %H:%M").to_string()
        };
        format!(
            "{}（{weekday}）{}〜{end_text}",
            self.day.format("%Y年%m月%d日"),
            self.start.format("%H:%M")
        )
    }
}

fn next_midnight(at: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    let next = at.date_naive() + Duration::days(1);
    jst()
        .from_local_datetime(&next.and_hms_opt(0, 0, 0).expect("0 時"))
        .single()
        .unwrap_or(at + Duration::days(1))
}

/// 契約開始日の前後（設定の営業日）の空いている枠を、1 日 1 枠で `count` 件まで出す。
/// 今日より前の枠・今から始まる枠・Zoom の予定と重なる枠は出さない。
pub fn plan_slots(
    spec: &SlotSpec,
    cal: &BusinessCalendar,
    base: NaiveDate,
    busy: &[Busy],
    now: DateTime<FixedOffset>,
) -> (Vec<Slot>, Vec<String>) {
    let now = now.with_timezone(&jst());
    let today = now.date_naive();
    let from = cal.sub(base, spec.before).max(today);
    let mut to = cal.add(base, spec.after);
    let mut warnings = Vec::new();
    if to < from {
        warnings.push(format!(
            "契約開始日の前後 {} 営業日（設定）がすべて過去のため、候補日は出せません",
            spec.before.max(spec.after)
        ));
        return (Vec::new(), warnings);
    }
    // Zoom の予定は今から ZOOM_HORIZON_DAYS 日先までしか読まない。その先の日は空きか分からないので候補にしない
    let known_until = today + Duration::days(ZOOM_HORIZON_DAYS - 1);
    if to > known_until {
        to = known_until;
        warnings.push(format!(
            "Zoom の予定を見ているのは {} までのため、それより後の日は候補にしていません",
            known_until.format("%Y年%m月%d日")
        ));
        if to < from {
            return (Vec::new(), warnings);
        }
    }
    // (始まり, 終わり, 長さが不明か)
    let intervals: Vec<(DateTime<FixedOffset>, DateTime<FixedOffset>, bool)> = busy
        .iter()
        .map(|b| {
            let s = b.start.with_timezone(&jst());
            match b.minutes {
                Some(m) => (s, s + Duration::minutes(m as i64), false),
                None => (s, next_midnight(s), true),
            }
        })
        .collect();
    let mut out: Vec<Slot> = Vec::new();
    let mut day = from;
    while day <= to && out.len() < spec.count {
        if cal.is_business_day(day) {
            for &t in &spec.start_times {
                let Some(start) = jst().from_local_datetime(&day.and_time(t)).single() else {
                    continue;
                };
                let end = start + Duration::minutes(spec.minutes as i64);
                if start <= now {
                    continue;
                }
                if intervals.iter().any(|(s, e, _)| *s < end && start < *e) {
                    continue;
                }
                out.push(Slot {
                    day,
                    start: t,
                    minutes: spec.minutes,
                });
                break;
            }
        }
        day += Duration::days(1);
    }
    if out.len() < spec.count {
        warnings.push(format!(
            "候補日は {} 件しか出せませんでした（設定は {} 件）",
            out.len(),
            spec.count
        ));
    }
    let unknown: BTreeSet<NaiveDate> = intervals
        .iter()
        .filter(|(_, _, unknown)| *unknown)
        .map(|(s, _, _)| s.date_naive())
        .filter(|d| *d >= from && *d <= to)
        .collect();
    if !unknown.is_empty() {
        warnings.push(format!(
            "長さが分からない Zoom の予定が {} 日ぶんあり、その日は候補から外しました",
            unknown.len()
        ));
    }
    (out, warnings)
}

// ---------------------------------------------------------------------------
// 組み立て（純粋。読むのは Inputs だけ）
// ---------------------------------------------------------------------------

/// 下書きの材料。
#[derive(Debug, Clone)]
pub struct Inputs {
    /// 取引の `consultant`（HubSpot の担当者の番号）
    pub consultant_id: Option<String>,
    /// 契約開始日（読めた日）
    pub contract_start: Option<NaiveDate>,
    /// 会社名（取引に結び付いた会社）
    pub company: Option<String>,
    /// コンタクトのメール（重複なし）
    pub contacts: Vec<String>,
    /// コンタクトが多く、一部だけ読んでいる
    pub contacts_truncated: bool,
    /// 担当の氏名
    pub owner_name: Option<String>,
    /// 担当の Zoom の予定
    pub zoom: ZoomState,
    /// 初回 MTG の予定日の記録（HR_HR 側）
    pub record: Option<FlowRecordValue>,
    /// HR_HR 側の記録を読めなかった（`record` が None でも「未入力」とは言えない）
    pub records_unread: bool,
    pub now: DateTime<FixedOffset>,
}

pub(super) fn parse_day(v: &str) -> Option<NaiveDate> {
    let v = v.trim();
    if let Ok(d) = NaiveDate::parse_from_str(v, "%Y-%m-%d") {
        return Some(d);
    }
    parse_hubspot_time(v).map(|d| d.date_naive())
}

/// 下書きを組み立てる。顧客あての文（表示とコピーだけ）と、予定日の記録の 2 つ。
pub fn assemble(task: &FlowTask, input: &Inputs, settings: &Resolved) -> Vec<FlowDraft> {
    let portal = deep_link::hubspot_portal_id();
    let mut warnings = vec![
        "空いている枠は Zoom の予定だけで見ています。社内の会議など、Zoom に無い予定は分かりません。"
            .to_string(),
    ];
    if let Some(r) = &input.record {
        warnings.insert(
            0,
            format!(
                "初回 MTG の予定日（{}）がもう入っています。この文は、日をまだ知らせていないか、日を変えるときだけ使います。",
                r.value
            ),
        );
    }
    let cal = calendar(&settings.slots.holidays);
    let (slots, slot_warnings) = match (&input.zoom, input.contract_start) {
        (ZoomState::Read(busy), Some(base)) => {
            plan_slots(&settings.slots, &cal, base, busy, input.now)
        }
        _ => (Vec::new(), Vec::new()),
    };
    match &input.zoom {
        ZoomState::NoOwner => warnings.push(
            "取引の担当（consultant）と担当者のメールが読めなかったため、候補日は出していません。"
                .into(),
        ),
        ZoomState::NotConfigured => {
            warnings.push("Zoom の設定が無いため、候補日は出していません。".into())
        }
        ZoomState::NotUsing => warnings.push(
            "担当は Zoom を使っていないため、空いている枠が分かりません。候補日は出していません。"
                .into(),
        ),
        ZoomState::Failed(why) => warnings.push(format!("{why}。候補日は出していません。")),
        ZoomState::Read(_) => warnings.extend(slot_warnings),
    }
    if input.contract_start.is_none() {
        warnings.push("取引に契約開始日が無いため、候補日は出していません。".into());
    }
    if input.owner_name.is_none() {
        warnings.push("担当の氏名が読めませんでした。".into());
    }
    if input.company.is_none() {
        warnings.push("会社名が分かりません（取引に会社が付いていないか、2 社以上あって主の会社が決まっていません）。".into());
    }
    if input.contacts.is_empty() {
        warnings.push("宛先になるコンタクトのメールがありません。".into());
    } else if input.contacts.len() > 1 {
        warnings.push(format!(
            "コンタクトが {} 件あります。宛先を確かめてください。",
            input.contacts.len()
        ));
    }
    if input.contacts_truncated {
        warnings.push("コンタクトが多いため、一部だけ読んでいます。".into());
    }

    let company = input
        .company
        .clone()
        .unwrap_or_else(|| "（会社名を確認してください）".into());
    let owner = input
        .owner_name
        .clone()
        .unwrap_or_else(|| "（担当名を確認してください）".into());
    let start = input
        .contract_start
        .map(|d| d.format("%Y年%m月%d日").to_string())
        .unwrap_or_else(|| "（契約開始日を確認してください）".into());
    let candidates = if slots.is_empty() {
        "（候補日をここに入れてください）".to_string()
    } else {
        slots
            .iter()
            .map(|s| format!("・{}", s.label()))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let values = [
        ("会社名", company.as_str()),
        ("担当", owner.as_str()),
        ("契約開始日", start.as_str()),
        ("候補日", candidates.as_str()),
    ];
    let body = fill(&settings.body, &values);
    let subject = fill(
        &settings.subject,
        &[("会社名", company.as_str()), ("担当", owner.as_str())],
    );

    let mail = FlowDraft {
        id: "mail".into(),
        kind: FlowDraftKind::Mail,
        title: "担当決定の知らせ（顧客あての下書き。表示とコピーだけ）".into(),
        body_text: Some(body),
        mail: Some(FlowMail {
            to: input.contacts.clone(),
            cc: Vec::new(),
            subject,
        }),
        fields: vec![
            FlowDraftField {
                label: "担当".into(),
                current: Some(
                    input
                        .owner_name
                        .clone()
                        .unwrap_or_else(|| "読めませんでした".into()),
                ),
                proposed: None,
                source: "取引の consultant（HubSpot の担当者）".into(),
            },
            FlowDraftField {
                label: "契約開始日".into(),
                current: Some(start.clone()),
                proposed: None,
                source: "取引の contract_start_date".into(),
            },
            FlowDraftField {
                label: "会社名".into(),
                current: Some(
                    input
                        .company
                        .clone()
                        .unwrap_or_else(|| "取引に結び付いていません".into()),
                ),
                proposed: None,
                source: "取引に結び付いた会社（HubSpot）".into(),
            },
            FlowDraftField {
                label: "宛先".into(),
                current: Some(if input.contacts.is_empty() {
                    "ありません".to_string()
                } else {
                    input.contacts.join("、")
                }),
                proposed: None,
                source: "取引に結び付いたコンタクトのメール".into(),
            },
        ],
        sources: vec![
            FlowDraftSource {
                label: "取引（HubSpot）".into(),
                url: Some(deep_link::record_url(
                    &portal,
                    RecordType::Deal,
                    &task.object_id,
                )),
                quote: None,
                at: None,
                audience: FlowAudience::Owner,
                deal_owner_only: false,
            },
            FlowDraftSource {
                label: "担当の Zoom の「これからの会議」".into(),
                url: None,
                quote: None,
                at: Some(
                    input
                        .now
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
                ),
                audience: FlowAudience::Owner,
                deal_owner_only: false,
            },
        ],
        warnings,
        ..Default::default()
    };

    let (record_state, record_warning) = match &input.record {
        None if input.records_unread => (
            "読めませんでした".to_string(),
            Some(
                "HR_HR 側の記録を読めませんでした。予定日が入っていないとは限りません。"
                    .to_string(),
            ),
        ),
        None => ("未入力".to_string(), None),
        Some(r) => match parse_day(&r.value) {
            Some(_) => (format!("{}（{}・{}）", r.value, r.by, r.at), None),
            None => (
                format!("{}（日付として読めません）", r.value),
                Some(
                    "初回 MTG の予定日の記録が日付として読めません。入れ直してください。"
                        .to_string(),
                ),
            ),
        },
    };
    let record = FlowDraft {
        id: "record".into(),
        kind: FlowDraftKind::Fields,
        title: "初回 MTG の予定日の記録".into(),
        fields: vec![FlowDraftField {
            label: "初回 MTG の予定日".into(),
            current: Some(record_state),
            proposed: None,
            source: "HR_HR の記録（flow_records の first_mtg_date）。HubSpot には書きません".into(),
        }],
        warnings: record_warning.into_iter().collect(),
        ..Default::default()
    };

    vec![mail, record]
}

// ---------------------------------------------------------------------------
// 読み取り（HubSpot。読むだけ）
// ---------------------------------------------------------------------------

/// 取引の主の会社。1 社ならその会社、2 社以上なら「主」の印 (`deal_to_company`) がある会社。
/// 決められなければ None (別の会社の名前を、お客様に送る文に入れない)
pub(super) fn main_company(refs: &[AssociationRef]) -> Option<&AssociationRef> {
    let first = refs.first()?;
    if refs.iter().all(|r| r.id == first.id) {
        return Some(first);
    }
    refs.iter()
        .find(|r| r.type_names.iter().any(|t| t == "deal_to_company"))
}

/// 取引の主の会社の名前。
pub(crate) async fn first_company(
    hubspot: &HubSpotClient,
    assoc: &BTreeMap<String, (Vec<AssociationRef>, bool)>,
) -> Result<Option<String>, DraftError> {
    let Some(id) = assoc
        .get("companies")
        .and_then(|(refs, _)| main_company(refs))
        .map(|r| r.id.clone())
    else {
        return Ok(None);
    };
    let rows = hubspot.batch_read("companies", &[id], &["name"]).await?;
    Ok(rows
        .first()
        .and_then(|r| r.properties.get("name").cloned().flatten())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty()))
}

/// 取引に結び付いたコンタクトのメール（重複なし・上限あり）。
pub(super) async fn contact_emails(
    hubspot: &HubSpotClient,
    assoc: &BTreeMap<String, (Vec<AssociationRef>, bool)>,
) -> Result<(Vec<String>, bool), DraftError> {
    const MAX_CONTACTS: usize = 20;
    let (refs, more) = assoc.get("contacts").cloned().unwrap_or_default();
    let mut ids: Vec<String> = refs.into_iter().map(|r| r.id).collect();
    ids.sort();
    ids.dedup();
    let truncated = more || ids.len() > MAX_CONTACTS;
    ids.truncate(MAX_CONTACTS);
    if ids.is_empty() {
        return Ok((Vec::new(), truncated));
    }
    let rows = hubspot.batch_read("contacts", &ids, &["email"]).await?;
    let mut out: Vec<String> = rows
        .iter()
        .filter_map(|r| r.properties.get("email").cloned().flatten())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    out.sort();
    out.dedup();
    Ok((out, truncated))
}

/// HubSpot の担当者の JSON から氏名（姓 + 名。求人・アポへ写す担当名と同じ
/// `consultant_webhook::owner_display_name` の形）。
pub(crate) fn owner_name_of(v: &Value) -> Option<String> {
    let name = crate::hubspot::consultant_webhook::owner_display_name(
        v["lastName"].as_str().unwrap_or(""),
        v["firstName"].as_str().unwrap_or(""),
    );
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
#[path = "cs_assigned_tests.rs"]
mod tests;
