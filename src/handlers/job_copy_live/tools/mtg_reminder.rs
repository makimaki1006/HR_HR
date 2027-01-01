//! MTG の前に、前回までに決まったことを知らせる（読むだけ。送らない）。
//!
//! 担当ごとに、これからの MTG（今日から `days` 日）を並べ、取引ごとに
//! 「前回までに決まったこと」（だれが・期限・元の記録・根拠）を出す。
//!
//! 決まり（数と日付と担当はすべてコードが決める。AI は使わない）:
//! - MTG の予定は 3 つから取る。どれから取ったかを出す。
//!   1. Zoom の予定（担当の Zoom の「これからの会議」）。取引への当て方は夜の更新の結び付け
//!      （`consulting_sync::mtg::link::Resolver`。案内メールの会議番号 → 過去の同じ会議番号 → 件名の会社名）と同じ。
//!   2. 議事の「次回の予定」（`CS_MTG` の `次回予定`。原文の日付を、その MTG の日を基準に読む）。
//!   3. メールからの推定（`CS_MTG実施日_メール由来` の「予定」）。
//! - 決まったことは、議事の「次回までの約束」（`抽出.yakusoku`）と、その後の電話の要約の「次にやること」。
//!   議事が無ければ「議事が無い」と出し、電話の要約から拾えたものだけを出す。メールは件名しか無いので、
//!   決まったことには数えず、件名を並べる（応募の報告のメールは件名に応募者が出るので出さない）。
//! - 終わったかは、記録で分かるものだけ「記録がある」と出す（求人の変更・送ったメール・電話）。
//!   約束の相手・期限・求人の職種と合わない記録は使わない。
//!   どれも中身が合っているかまでは分からないので「済み」にはしない。それ以外は「確かめてください」。
//! - 応募者の氏名・電話・メールは読まない。記録の文・件名に入った名前は伏せる（`mask_names`）。
//! - 古い宿題（2 週間より前・期限から 1 週間以上過ぎた）は消さずに印を付け、画面で畳む。
//!   要約の無い電話は本数とリンクを出す（決まったことが抜けていると分かるように）。
use super::*;
use crate::consulting_sync::mtg::link::{LDeal, Meeting, Resolver};
use crate::handlers::cs_dashboard as cs;
use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveTime, Timelike, Utc, Weekday};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

/// 見る日数の既定と上限。
pub(crate) const DEFAULT_DAYS: u32 = 7;
const MAX_DAYS: u32 = 14;
/// 議事を「前回の議事」として使う古さの上限。
const MINUTES_MAX_AGE: i64 = 120;
/// MTG の記録が無いとき、電話の要約を遡る日数。
const CALL_LOOKBACK: i64 = 30;
/// 1 つの取引に並べる電話・メールの数の上限。
const MAX_CALLS: usize = 5;
const MAX_MAILS: usize = 5;
/// Zoom の予定は、これより先は「予定がある」かだけ見る。
const ZOOM_HORIZON_DAYS: u64 = 60;
/// 決まった日からこの日数より前の作業は「古い宿題」に畳む（仮の値）。
const OLD_DAYS: i64 = 14;
/// 期限からこの日数以上過ぎた作業も「古い宿題」に畳む（仮の値）。
const OVERDUE_OLD_DAYS: i64 = 7;
/// 期限の無い約束で、終わった手がかりを探す日数（仮の値）。
const EVIDENCE_DAYS: u64 = 14;
/// 要約の無い電話として知らせる長さ（秒）。
const UNSUMMARIZED_SEC: f64 = 60.0;
/// 開いた MTG の日が、この日数以内に並ぶときは同じ MTG とみなす（仮の値）。
const SAME_MTG_DAYS: i64 = 3;

// ───────── 応答の形 ─────────

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub(crate) struct ReminderQuery {
    /// `me`（既定）/ `all` / 担当者の ID（`,` で区切って複数）。
    #[serde(default)]
    pub(crate) owner: Option<String>,
    /// 今日から何日先まで見るか（1〜14、既定 7）。
    #[serde(default)]
    pub(crate) days: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ReminderWho")]
pub(crate) enum Who {
    /// 弊社
    Ours,
    /// お客様
    Customer,
    /// 両方
    Both,
    /// 分からない
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ReminderSourceKind")]
pub(crate) enum SourceKind {
    /// Zoom の予定
    Zoom,
    /// 議事の「次回の予定」
    Minutes,
    /// メールからの推定
    Mail,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderSource")]
pub(crate) struct MeetingSource {
    pub(crate) kind: SourceKind,
    /// 画面に出す説明（例「Zoom の予定『…』」）。
    pub(crate) detail: String,
    /// 取引への当て方・日付の読み方。
    pub(crate) how: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderUpcoming")]
pub(crate) struct Upcoming {
    pub(crate) date: String,
    /// 分かるときだけ（HH:MM、日本時間）。
    pub(crate) time: Option<String>,
    pub(crate) sources: Vec<MeetingSource>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ReminderItemFrom")]
pub(crate) enum ItemFrom {
    /// MTG の議事
    Minutes,
    /// 電話の要約
    Call,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ReminderItemState")]
pub(crate) enum ItemState {
    /// 終わった手がかりになる記録がある（中身が合っているかは人が確かめる）。
    Recorded,
    /// 記録からは分からない。確かめてください。
    Check,
    /// 人が「やること」で「済み」にした。
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderItem")]
pub(crate) struct Item {
    pub(crate) from: ItemFrom,
    /// 決まった日（MTG・電話の日）。
    pub(crate) said_on: String,
    pub(crate) text: String,
    pub(crate) who: Who,
    /// 記録にあった「だれ」の原文（無ければ空）。
    pub(crate) who_raw: String,
    /// 期限を日付にできたとき。
    pub(crate) due: Option<String>,
    /// 記録にあった期限の原文（無ければ空）。
    pub(crate) due_raw: String,
    /// 期限が「次回の MTG まで」。
    pub(crate) due_next_mtg: bool,
    /// 期限を過ぎていて、終わった記録も無い。
    pub(crate) overdue: bool,
    pub(crate) state: ItemState,
    /// 終わった手がかりの記録（`state` が `recorded` のとき）。
    pub(crate) evidence: Option<String>,
    /// 根拠の原文の引用（議事の発言）。無ければ None。
    pub(crate) quote: Option<String>,
    /// 根拠の要約（電話の要約。AI が書いた要約で、原文ではない）。
    pub(crate) basis: Option<String>,
    /// 元の記録へのリンク。
    pub(crate) link: Option<String>,
    pub(crate) link_label: String,
    /// 古いかもしれない理由（無ければ None）。
    pub(crate) stale: Option<String>,
    /// 終わったかを記録から確かめられない理由（求人の変更を見ている範囲など）。
    pub(crate) limit: Option<String>,
    /// 予定を書いただけの文（「25日10時に打ち合わせ」）。やることではないので期限切れにしない。
    pub(crate) event: bool,
    /// 古い宿題（決まった日が `OLD_DAYS` 日より前か、期限を `OVERDUE_OLD_DAYS` 日以上過ぎた）。
    /// 消さずに、画面では「古い宿題」に畳む。
    pub(crate) old: bool,
    /// 約束を見分ける印（名前を伏せる前の文の要約値の頭。文は戻せない）。画面には返さない。
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) mark: String,
}

/// 要約の無い電話（決まったことが抜けているかもしれない）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderCallRef")]
pub(crate) struct CallRef {
    pub(crate) date: String,
    pub(crate) secs: u32,
    pub(crate) link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderMail")]
pub(crate) struct MailRef {
    pub(crate) date: String,
    /// `sent`（弊社が送った）/ `received`（受けた）
    pub(crate) direction: String,
    pub(crate) kind: String,
    /// 件名（担当と管理者でない人には空。[`hide_mail_subjects`]）。
    pub(crate) subject: String,
    /// 件名を外したか（担当と管理者でない人）。
    pub(crate) subject_hidden: bool,
    pub(crate) link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderDealCard")]
pub(crate) struct DealCard {
    pub(crate) deal_id: String,
    pub(crate) deal_name: String,
    pub(crate) company: String,
    pub(crate) owner_name: String,
    pub(crate) hubspot_url: String,
    pub(crate) page_url: String,
    pub(crate) upcoming: Vec<Upcoming>,
    /// 最後に開いた MTG の日（録画・Zoom の開催記録・メールの推定のどれか）。
    pub(crate) last_mtg: Option<String>,
    /// 決まったことを取った議事の MTG の日。議事が無ければ None。
    pub(crate) minutes_date: Option<String>,
    /// 議事についての説明（「議事が無い」、議事の後に議事の無い MTG があること）。
    pub(crate) minutes_note: String,
    /// 決まったこと（担当と管理者でない人には空。[`hide_promises`]）。
    pub(crate) items: Vec<Item>,
    /// 決まったことを外したときの件数（担当と管理者でない人だけ。予定を書いただけの文と、「済み」にしたものは数えない）。
    pub(crate) hidden_items: Option<usize>,
    /// 最後の MTG（無ければ直近 30 日）からのメール（件名だけ）。
    pub(crate) mails: Vec<MailRef>,
    /// 出さなかった応募の報告のメールの数。
    pub(crate) applicant_mails: usize,
    /// 同じ期間の、60 秒以上で要約の無い電話（新しい順に `MAX_CALLS` 本まで）。
    pub(crate) unsummarized_calls: Vec<CallRef>,
    /// 要約の無い電話の本数（並べなかった分も含む）。
    pub(crate) unsummarized_count: usize,
    /// 人が入れた Indeed の一覧の要約（下調べと同じ記録。D151）。入っていない・止まっていれば None。
    pub(crate) indeed: Option<crate::flow::indeed::IndeedSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderDealRef")]
pub(crate) struct DealRef {
    pub(crate) deal_id: String,
    pub(crate) deal_name: String,
    pub(crate) company: String,
    pub(crate) owner_name: String,
    pub(crate) page_url: String,
    /// HubSpot の「CSアクション予定日」（入っていれば）。
    pub(crate) action_date: Option<String>,
    /// 予定が分かっているなら、次の MTG の日（見る日数より先）。
    pub(crate) next_mtg: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderUnlinkedZoom")]
pub(crate) struct UnlinkedZoom {
    pub(crate) date: String,
    pub(crate) time: Option<String>,
    pub(crate) topic: String,
    pub(crate) host_name: String,
    pub(crate) reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, TS)]
pub(crate) struct ReminderCounts {
    /// 見ている担当の、稼働中の取引。
    pub(crate) deals: usize,
    /// 見る日数の中に MTG の予定がある取引。
    pub(crate) with_meeting: usize,
    /// 予定はあるが、見る日数より先だけの取引。
    pub(crate) later_only: usize,
    /// 予定が分からない取引。
    pub(crate) unknown: usize,
    /// そのうち HubSpot の「CSアクション予定日」が見る日数の中にある取引（MTG とは限らない）。
    pub(crate) unknown_with_action: usize,
    /// 予定のうち、それぞれの出どころで分かった取引の数（重なりあり）。
    pub(crate) from_zoom: usize,
    pub(crate) from_minutes: usize,
    pub(crate) from_mail: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReminderStatus {
    #[default]
    Ready,
    /// 取引の一覧を準備している。
    Preparing,
    /// 担当を選んでもらう・答えられない（`notes` に理由）。
    Cannot,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, TS)]
pub(crate) struct ReminderAnswer {
    pub(crate) status: ReminderStatus,
    pub(crate) today: String,
    pub(crate) to: String,
    pub(crate) days: u32,
    /// 見ている担当（「全員」も）。
    pub(crate) owner_label: String,
    pub(crate) owner: String,
    /// 担当を選ぶ候補。
    pub(crate) owners: Vec<AskChoice>,
    pub(crate) cards: Vec<DealCard>,
    pub(crate) counts: ReminderCounts,
    /// 予定が分からない取引。
    pub(crate) unknown_deals: Vec<DealRef>,
    /// 見る日数より先にだけ予定がある取引。
    pub(crate) later_deals: Vec<DealRef>,
    /// 見る日数の中にある Zoom の予定のうち、取引に当てられなかったもの。
    pub(crate) unlinked_zoom: Vec<UnlinkedZoom>,
    /// 読めなかったもの・気を付けること。
    pub(crate) notes: Vec<String>,
    /// 読めなかったもの（`notes` にも書いてある）。知らせの DM が使う。画面には返さない。
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) gaps: Vec<Gap>,
    /// コンサルKPI のシートの、データを取った日。画面には返さない。
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) data_day: Option<NaiveDate>,
}

/// 読めなかったもの 1 つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gap {
    pub(crate) what: String,
    /// これが読めないと、MTG の予定そのものが抜ける。
    pub(crate) plans: bool,
}

// ───────── 日付・期限・だれの読み取り（コードで決める） ─────────

static KANJI_NUM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[〇一二三四五六七八九十]+").expect("regex"));
static MONTH_DAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{1,2})\s*月\s*の?\s*(\d{1,2})\s*(?:日|の|\s*[（(]?\s*[月火水木金土日]曜)")
        .expect("regex")
});
static SLASH_DAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^\d])(\d{1,2})\s*/\s*(\d{1,2})(?:[^\d]|$)").expect("regex")
});
static DAY_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^\d月/])(\d{1,2})\s*(?:日|\s*[（(]?\s*[月火水木金土日]曜)").expect("regex")
});
static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{1,2})\s*(?:時\s*(?:(\d{1,2})\s*分|(半))?|:\s*(\d{2}))").expect("regex")
});
static WEEKDAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([月火水木金土日])曜|[（(]\s*([月火水木金土日])\s*[）)]").expect("regex")
});
static NEXT_WEEK_DAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(再来週|来週|今週)\s*の?\s*([月火水木金土日])曜").expect("regex")
});

/// 漢数字（十一・二十 など 99 まで）を算用数字にする。
fn kanji_digits(text: &str) -> String {
    KANJI_NUM
        .replace_all(text, |c: &regex::Captures| {
            let s = &c[0];
            let digit = |ch: char| "〇一二三四五六七八九".chars().position(|x| x == ch);
            let v = match s.find('十') {
                None => s
                    .chars()
                    .try_fold(0usize, |acc, ch| digit(ch).map(|d| acc * 10 + d)),
                Some(_) => {
                    let mut parts = s.splitn(2, '十');
                    let tens = parts.next().unwrap_or("");
                    let ones = parts.next().unwrap_or("");
                    let t = if tens.is_empty() {
                        Some(1)
                    } else {
                        tens.chars().next().and_then(digit)
                    };
                    let o = if ones.is_empty() {
                        Some(0)
                    } else {
                        ones.chars().next().and_then(digit)
                    };
                    t.zip(o).map(|(t, o)| t * 10 + o)
                }
            };
            v.map_or_else(|| s.to_string(), |v| v.to_string())
        })
        .into_owned()
}

fn plain(text: &str) -> String {
    kanji_digits(&text.nfkc().collect::<String>())
}

fn weekday_of(c: &str) -> Option<Weekday> {
    Some(match c {
        "月" => Weekday::Mon,
        "火" => Weekday::Tue,
        "水" => Weekday::Wed,
        "木" => Weekday::Thu,
        "金" => Weekday::Fri,
        "土" => Weekday::Sat,
        "日" => Weekday::Sun,
        _ => return None,
    })
}

/// 書いてある曜日（「火曜」「（火）」）。
fn weekday_in(t: &str) -> Option<Weekday> {
    let c = WEEKDAY.captures(t)?;
    weekday_of(c.get(1).or(c.get(2))?.as_str())
}

/// 読んだ日付。`sure` は曜日などと食い違いが無いか。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReadDate {
    pub(crate) date: NaiveDate,
    pub(crate) time: Option<NaiveTime>,
    pub(crate) sure: bool,
}

/// 月と日から、`base` 以後でいちばん近い日。月が無ければ `base` の月か翌月。
fn date_after(base: NaiveDate, month: Option<u32>, day: u32) -> Option<NaiveDate> {
    match month {
        Some(m) => {
            let this = NaiveDate::from_ymd_opt(base.year(), m, day)?;
            if this >= base {
                Some(this)
            } else {
                NaiveDate::from_ymd_opt(base.year() + 1, m, day)
            }
        }
        None => {
            let this = NaiveDate::from_ymd_opt(base.year(), base.month(), day);
            if let Some(d) = this.filter(|d| *d >= base) {
                return Some(d);
            }
            let next = base
                .with_day(1)?
                .checked_add_months(chrono::Months::new(1))?;
            NaiveDate::from_ymd_opt(next.year(), next.month(), day)
        }
    }
}

/// 議事の「次回の予定」の原文（「11月26日 14時」「12月の二日の十時」「24日（火曜日）一時」など）を、
/// その MTG の日 `base` を基準に読む。読めなければ None。
pub(crate) fn read_meeting_date(text: &str, base: NaiveDate) -> Option<ReadDate> {
    let t = plain(text);
    if t.trim().is_empty() {
        return None;
    }
    let mut date = None;
    if let Some(c) = NEXT_WEEK_DAY.captures(&t) {
        let wd = weekday_of(&c[2])?;
        let weeks = match &c[1] {
            "今週" => 0,
            "来週" => 1,
            _ => 2,
        };
        let monday = base - Days::new(u64::from(base.weekday().num_days_from_monday()));
        date = Some(monday + Days::new(weeks * 7 + u64::from(wd.num_days_from_monday())));
    } else if t.contains("明後日") {
        date = Some(base + Days::new(2));
    } else if t.contains("明日") {
        date = Some(base + Days::new(1));
    }
    if date.is_none() {
        let md = MONTH_DAY
            .captures(&t)
            .or_else(|| SLASH_DAY.captures(&t))
            .and_then(|c| Some((c[1].parse::<u32>().ok()?, c[2].parse::<u32>().ok()?)));
        date = match md {
            Some((m, d)) if (1..=12).contains(&m) => date_after(base, Some(m), d),
            _ => DAY_ONLY
                .captures(&t)
                .and_then(|c| c[1].parse::<u32>().ok())
                .and_then(|d| {
                    // 月が無く曜日があるときは、曜日が合う最初の月（3 か月先まで）を選ぶ。
                    let wd = weekday_in(&t);
                    let first = date_after(base, None, d)?;
                    let fit = wd.and_then(|wd| {
                        (0..3).find_map(|k| {
                            let m = first
                                .with_day(1)?
                                .checked_add_months(chrono::Months::new(k))?;
                            NaiveDate::from_ymd_opt(m.year(), m.month(), d)
                                .filter(|x| x.weekday() == wd)
                        })
                    });
                    Some(fit.unwrap_or(first))
                }),
        };
    }
    let date = date?;
    // 曜日が書いてあれば突き合わせる（食い違えば「確かでない」）。
    let sure = weekday_in(&t).is_none_or(|wd| wd == date.weekday());
    let time = time_of(&t);
    Some(ReadDate { date, time, sure })
}

/// 時刻（「14時」「十時半」「一時」「15:30」）。1〜7 時は午後とみなす（仕事の打ち合わせの時間帯。仮の決まり）。
fn time_of(t: &str) -> Option<NaiveTime> {
    // 月日の数字（「11月26日」）を時刻と取り違えないよう、「時」「:」の付く数字だけを見る。
    let c = TIME.captures(t)?;
    let mut h: u32 = c[1].parse().ok()?;
    let m: u32 = if c.get(3).is_some() {
        30
    } else {
        c.get(2)
            .or(c.get(4))
            .and_then(|x| x.as_str().parse().ok())
            .unwrap_or(0)
    };
    if (1..=7).contains(&h) {
        h += 12;
    }
    NaiveTime::from_hms_opt(h, m, 0)
}

/// 期限の読み取りの結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Due {
    Date(NaiveDate),
    /// 次回の MTG まで
    NextMtg,
    None,
}

fn friday_of(d: NaiveDate) -> NaiveDate {
    let n = d.weekday().num_days_from_monday();
    if n <= 4 {
        d + Days::new(u64::from(4 - n))
    } else {
        d
    }
}

fn month_end(d: NaiveDate) -> Option<NaiveDate> {
    d.with_day(1)?
        .checked_add_months(chrono::Months::new(1))
        .map(|n| n - Days::new(1))
}

static MONTH_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d{1,2})\s*月\s*(?:末|いっぱい|中)").expect("regex"));
static MONTH_PART: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{1,2}\s*月\s*(?:上旬|初旬|中旬|下旬|前半|後半|頭)").expect("regex")
});

/// 期限の原文（「明日中」「今週中」「11月17日」「次回MTGまで」など）を、決まった日 `base` を基準に読む。
pub(crate) fn read_due(text: &str, base: NaiveDate) -> Due {
    let t = plain(text);
    let t = t.trim();
    if t.is_empty() {
        return Due::None;
    }
    if t.contains("次回") || t.contains("次の打ち合わせ") || t.contains("次のMTG") {
        return Due::NextMtg;
    }
    // 「明日以降」「18日以降」は始まりで、期限ではない（「まで」があれば期限として読む）。
    if t.contains("以降") && !t.contains("まで") {
        return Due::None;
    }
    // 「…まで」があれば、その直前の日付を期限にする（末尾から短い順に、日付として読める所を探す）。
    if let Some(i) = t.find("まで") {
        let before: Vec<char> = t[..i].chars().collect();
        let found = (2..=before.len().min(14)).find_map(|k| {
            // 日付の途中で切らない（「18日」の「8日」、「2月18日」の「18日」を読まない）。
            let cut = before.len() - k;
            if cut > 0
                && (before[cut - 1].is_ascii_digit() || matches!(before[cut - 1], '月' | '/'))
            {
                return None;
            }
            let tail: String = before[cut..].iter().collect();
            read_meeting_date(&tail, base)
        });
        if let Some(d) = found {
            return Due::Date(d.date);
        }
    }
    if let Some(d) = read_meeting_date(t, base) {
        return Due::Date(d.date);
    }
    if MONTH_PART.is_match(t) {
        return Due::None;
    }
    // 「11月末」はその月の末日。「11月中旬」のように末日でない言い方は日付にしない。
    if let Some(c) = MONTH_END.captures(t) {
        let m: u32 = c[1].parse().unwrap_or(0);
        return NaiveDate::from_ymd_opt(base.year(), m, 1)
            .map(|first| {
                if first < base.with_day(1).unwrap_or(base) {
                    first.with_year(base.year() + 1).unwrap_or(first)
                } else {
                    first
                }
            })
            .and_then(month_end)
            .map_or(Due::None, Due::Date);
    }
    if ["今日", "本日", "この後", "このあと", "すぐ", "至急", "当日"]
        .iter()
        .any(|w| t.contains(w))
    {
        return Due::Date(base);
    }
    if t.contains("再来週") {
        return Due::Date(friday_of(base + Days::new(14)));
    }
    if t.contains("来週") {
        return Due::Date(friday_of(base + Days::new(7)));
    }
    if t.contains("今週") || t.contains("週内") {
        return Due::Date(friday_of(base));
    }
    if t.contains("来月") {
        return base
            .checked_add_months(chrono::Months::new(1))
            .and_then(month_end)
            .map_or(Due::None, Due::Date);
    }
    if t.contains("今月") || t.contains("月内") || t.contains("月末") {
        return month_end(base).map_or(Due::None, Due::Date);
    }
    if t.contains("年内") {
        return NaiveDate::from_ymd_opt(base.year(), 12, 31).map_or(Due::None, Due::Date);
    }
    Due::None
}

/// 名前の比べ方: 空白を除き NFKC。
fn name_key(s: &str) -> String {
    s.nfkc().filter(|c| !c.is_whitespace()).collect::<String>()
}

/// 社内の人の名前（空白を除いたもの）と姓（名前の最初の空白の前）。
pub(crate) struct Internal {
    names: Vec<String>,
    surnames: Vec<String>,
}
impl Internal {
    pub(crate) fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let raw: Vec<String> = names
            .into_iter()
            .map(|n| n.nfkc().collect::<String>())
            .filter(|n| n.trim() != "氏名未登録")
            .collect();
        let mut surnames: Vec<String> = raw
            .iter()
            .filter_map(|n| {
                n.split_whitespace()
                    .next()
                    .filter(|_| n.split_whitespace().count() >= 2)
            })
            .map(str::to_string)
            .filter(|s| s.chars().count() >= 2)
            .collect();
        surnames.sort();
        surnames.dedup();
        let mut names: Vec<String> = raw
            .iter()
            .map(|n| name_key(n))
            .filter(|n| n.chars().count() >= 2)
            .collect();
        names.sort();
        names.dedup();
        Self { names, surnames }
    }
    /// 社員の姓名（空白なし、3 文字以上）と同じか。
    fn is_full_name(&self, name: &str) -> bool {
        let k = name_key(name);
        k.chars().count() >= 3 && self.names.contains(&k)
    }
    /// 文に「社員の姓（または姓名）＋から・が・は・：」があるか（「架空から顧客へ連絡する」「架空太郎は送る」）。
    fn acts(&self, head: &str) -> bool {
        self.surnames.iter().chain(self.names.iter()).any(|s| {
            ["から", "が", "は", "：", ":"]
                .iter()
                .any(|p| head.contains(&format!("{s}{p}")))
        })
    }
    /// 名前（姓だけも可）が社内の人か。
    fn has(&self, name: &str) -> bool {
        let k = name_key(name);
        k.chars().count() >= 2 && self.names.iter().any(|n| n == &k || n.starts_with(&k))
    }
    /// 文の中に社内の人の名前（姓名・空白なし）があるか。
    fn mentioned(&self, text: &str) -> bool {
        let k = name_key(text);
        self.names
            .iter()
            .any(|n| n.chars().count() >= 3 && k.contains(n.as_str()))
    }
}

/// 議事の「だれ」（自社 / 顧客 / 氏名）。
pub(crate) fn who_of_owner(raw: &str, internal: &Internal) -> Who {
    let t = raw.nfkc().collect::<String>();
    let t = t.trim();
    if t.is_empty() {
        return Who::Unknown;
    }
    let has = |ws: &[&str]| ws.iter().any(|w| t.contains(w));
    let ours = has(&["自社", "弊社", "当社"]);
    let customer = has(&["顧客", "先方", "お客様", "クライアント"]);
    let both = has(&["両方", "双方", "両社"]);
    match (ours || both, customer || both) {
        (true, true) => Who::Both,
        (true, false) => Who::Ours,
        (false, true) => Who::Customer,
        _ if internal.has(t) => Who::Ours,
        _ => Who::Unknown,
    }
}

/// 文の中で、お客様がする側に立つ言い方（「顧客は」「先方が」「顧客側で」「顧客にて」「通話相手：」）。
static CUSTOMER_ACTOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:顧客|先方|お客様|お客さま|クライアント|通話相手|相手)(?:の担当者|担当者|様)?(?:側)?(?:は|が|で|にて|：|:)")
        .expect("regex")
});
/// 文の中で、弊社がする側に立つ言い方（「自社は」「自社（担当）が」「自社架空は」「弊社から」）。
static OURS_ACTOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:自社|弊社|当社)(?:[（(][^）)]{0,10}[）)])?[一-龥々ぁ-ん]{0,6}?(?:は|が|：|:|から)",
    )
    .expect("regex")
});
/// 「顧客が不在の場合は」のような条件の部分。する人を言っていないので、「だれ」を見る前に除く。
static CUSTOMER_CONDITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:顧客|先方|お客様|お客さま|クライアント|相手)(?:の担当者|担当者|様|側)?が[^、。]{0,15}?(?:場合|なら|とき)(?:に)?(?:は)?、?",
    )
    .expect("regex")
});
/// お客様が、される側（「顧客へ連絡する」「顧客と相談する」）。
static CUSTOMER_OBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:顧客|先方|お客様|お客さま|クライアント)(?:様|側|の担当者|担当者)?(?:に|へ|と)")
        .expect("regex")
});

/// 電話の要約の「次にやること」の 1 文の「だれ」。
/// 1. 文の中の、する側の言い方を全部見る（「顧客は…、自社は…」なら両方）。
/// 2. 無ければ、文の主語（最初の「は」「が」「：」の前）と文の頭の言葉で決める。
/// 3. お客様がされる側にだけ出てくる文（「顧客へ連絡する」）は弊社。それでも決められなければ不明。
pub(crate) fn who_of_sentence(s: &str, internal: &Internal) -> Who {
    let t = s.nfkc().collect::<String>();
    let t = CUSTOMER_CONDITION.replace_all(&t, "");
    let t = t.trim();
    let ours_act = OURS_ACTOR.is_match(t) || internal.acts(t);
    let customer_act = CUSTOMER_ACTOR.is_match(t);
    match (ours_act, customer_act) {
        (true, true) => return Who::Both,
        (true, false) => return Who::Ours,
        (false, true) => return Who::Customer,
        _ => {}
    }
    let customer_words = ["顧客", "先方", "お客様", "相手", "クライアント"];
    let ours_words = ["自社", "弊社", "当社"];
    let has = |x: &str, ws: &[&str]| ws.iter().any(|w| x.contains(w));
    // 主語: 先頭 25 文字の中の、最初の「は」「が」「：」「:」の前。
    let head: String = t.chars().take(25).collect();
    let subject = head
        .find(['は', 'が', '：', ':'])
        .map(|i| head[..i].trim().to_string())
        .filter(|x| !x.is_empty());
    if let Some(sub) = subject.as_deref() {
        let (c, o) = (has(sub, &customer_words), has(sub, &ours_words));
        match (o, c) {
            (true, true) => return Who::Both,
            (true, false) => return Who::Ours,
            (false, true) => return Who::Customer,
            _ => {}
        }
        // 社員の名前（姓だけも）。「様・さん・氏」が付く人は、社員と同じ姓でも弊社にしない
        // （応募者・顧客の人と社員の姓が重なることがあるため。要約が社員に「氏」を付けた文は「分からない」になる）。
        let bare = sub.trim_end_matches(['氏', '様']).trim_end_matches("さん");
        if bare == sub && (internal.has(sub) || internal.mentioned(sub)) {
            return Who::Ours;
        }
        if bare != sub {
            return Who::Unknown;
        }
    }
    let head: String = t.chars().take(30).collect();
    let starts = |ws: &[&str]| ws.iter().any(|w| head.starts_with(w));
    // 「顧客に電話し、折り返しを待つ」は弊社がすること。「顧客に送ってもらう」はお客様がすること。
    let to_customer = CUSTOMER_OBJECT.find(&head).is_some_and(|m| {
        // 「顧客による確認」の「に」は、される側の言い方ではない。
        m.start() == 0
            && !["よる", "より", "よって"]
                .iter()
                .any(|w| head[m.end()..].starts_with(w))
    }) && !["もらう", "もらい", "いただく", "いただき", "依頼済"]
        .iter()
        .any(|w| t.contains(w));
    if starts(&customer_words) && !to_customer {
        return Who::Customer;
    }
    if starts(&ours_words) {
        return Who::Ours;
    }
    if internal.acts(&head) {
        return Who::Ours;
    }
    let ours = has(&head, &ours_words) || internal.mentioned(&head);
    let customer = has(&head, &customer_words);
    match (ours, customer) {
        (true, true) => Who::Both,
        (true, false) => Who::Ours,
        // お客様がされる側にだけ出てくる（する側の言い方は上で見た）。
        (false, true) if CUSTOMER_OBJECT.is_match(&head) => Who::Ours,
        (false, true) => Who::Customer,
        _ => Who::Unknown,
    }
}

/// 「（姓 ）名＋（空白）＋敬称」。姓と名の間・名と敬称の間の空白も含める（件名の「架空 花子 さま」など）。
/// カタカナ・アルファベットの姓名は「・」でつながる分も含める（「カクウ ハナコ様」「カクウ・ハナコ様」）。
static HONORIFIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"((?:[一-龥々〆ヵヶ]{1,4}[ 　]|[ァ-ヴー]{2,10}[ 　・]|[A-Za-z]{2,15}[ 　・])?(?:[一-龥々〆ヵヶ]{1,5}|[ァ-ヴー]{2,10}|[ぁ-ゖ]{2,6}|[A-Za-z]{2,15}))[ 　]?(さん|さま|様|氏|殿|くん|ちゃん)").expect("regex")
});
/// 「応募者（…）」のかっこの中（敬称が無くても名前なので伏せる）。
static PERSON_PAREN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(応募者|候補者|求職者|内定者|入社予定者)[ 　]*[（(]([^）)]{1,20})[）)]")
        .expect("regex")
});
/// 「候補者：〇〇」「応募者:〇〇」の後ろの名前（漢字・カタカナ。カタカナは空白・「・」でつながる分も）。
static PERSON_COLON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(応募者|候補者|求職者|内定者|入社予定者)([ 　]*[：:][ 　]*)([一-龥々〆ヵヶ]{2,5}|[ァ-ヴー]{2,10}(?:[ 　・][ァ-ヴー]{2,10})?)").expect("regex")
});
/// 応募者の話をしている文（この言葉がある文では、敬称の無い姓名も伏せる）。
static APPLICANT_TALK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"応募|面接|面談|選考|候補者|求職者|内定|入社|履歴書|職務経歴|辞退|採否|合否")
        .expect("regex")
});
/// 漢字の続き（姓名の候補）。
static KANJI_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[一-龥々〆ヵヶ]+").expect("regex"));
/// よくある 2 字以上の姓（1 字の姓は「原因」「森林」などと見分けられないので入れない。社員の姓と合わせて、敬称の無い姓名を見分けるのに使う）。一般の姓の一覧で、特定の人の名前ではない。
const COMMON_SURNAMES: [&str; 104] = [
    "佐藤",
    "鈴木",
    "高橋",
    "田中",
    "伊藤",
    "渡辺",
    "山本",
    "中村",
    "小林",
    "加藤",
    "吉田",
    "山田",
    "佐々木",
    "山口",
    "松本",
    "井上",
    "木村",
    "斎藤",
    "清水",
    "山崎",
    "池田",
    "橋本",
    "阿部",
    "石川",
    "山下",
    "中島",
    "石井",
    "小川",
    "前田",
    "岡田",
    "長谷川",
    "藤田",
    "後藤",
    "近藤",
    "村上",
    "遠藤",
    "青木",
    "坂本",
    "斉藤",
    "福田",
    "太田",
    "西村",
    "藤井",
    "金子",
    "岡本",
    "藤原",
    "中野",
    "三浦",
    "原田",
    "中川",
    "松田",
    "竹内",
    "小野",
    "田村",
    "中山",
    "和田",
    "石田",
    "森田",
    "上田",
    "内田",
    "柴田",
    "酒井",
    "宮崎",
    "横山",
    "高木",
    "安藤",
    "宮本",
    "大野",
    "小島",
    "谷口",
    "今井",
    "工藤",
    "高田",
    "増田",
    "丸山",
    "杉山",
    "村田",
    "大塚",
    "新井",
    "小山",
    "平野",
    "藤本",
    "河野",
    "上野",
    "野口",
    "武田",
    "松井",
    "千葉",
    "岩崎",
    "菅原",
    "木下",
    "久保",
    "佐野",
    "野村",
    "松尾",
    "菊地",
    "渡部",
    "久保田",
    "小野寺",
    "小野田",
    "五十嵐",
    "佐久間",
    "長谷部",
    "大久保",
];
/// 姓の後ろがこの字で終われば、名前ではない（役職・場所・会社・部署など。「中村区」「伊藤部長」「松本工場」）。
const NOT_GIVEN_END: &str =
    "長区市町村県都府道駅線便部課社店所場園院校局署係班組宛側産製商運送通建設材機電化薬本支営事務寮様氏殿業報屋堂会舎協";
/// 姓の後ろにこの言葉があれば、名前ではない（「〇〇本人」「〇〇代表」「〇〇経由」「〇〇在住」「〇〇様以降」）。
const NOT_GIVEN_WORDS: [&str; 12] = [
    "本人", "代表", "経由", "在住", "以降", "以外", "向", "様", "氏", "殿", "君", "宛",
];
/// 人を指す言葉・あいさつで、名前ではないもの（伏せない）。終わりが一致すれば伏せない。
const NOT_NAMES: [&str; 32] = [
    "お客",
    "客",
    "皆",
    "みな",
    "顧客",
    "応募者",
    "候補者",
    "担当者",
    "ご担当者",
    "先方",
    "奥",
    "各",
    "担当",
    "貴",
    "同",
    "仕",
    "模",
    "多",
    "異",
    "有",
    "態",
    "文",
    "苦労",
    "ごくろう",
    "世話",
    "疲れ",
    "おつかれ",
    "おかげ",
    "お陰",
    "おたがい",
    "お互い",
    "ごちそう",
];
/// 敬称の字の後ろがこれなら、敬称ではない（「様子」「様式」「氏名」「殿堂」）。
fn not_honorific(suffix: &str, next: Option<char>) -> bool {
    matches!(
        (suffix, next),
        ("様", Some('子' | '式' | '々' | '相' | '態')) | ("氏", Some('名')) | ("殿", Some('堂'))
    )
}

/// 「〇〇さん・〇〇さま・〇〇様・〇〇氏・〇〇殿」の名前と、「応募者（〇〇）」のかっこの中を「（名前）」にする。
/// 電話の要約・議事・メールの件名・Zoom の予定の件名には応募者の名前が入ることがあり、
/// 顧客の担当者と見分けられないので、どちらも伏せる。
/// 社員の姓名がそのまま一致するときだけ伏せない（姓だけだと応募者・顧客の人と重なるので伏せる）。
/// Zoom の会議番号・パスコードも伏せる（知っていれば会議に入れるため）。
pub(crate) fn mask_names(text: &str, internal: &Internal) -> String {
    let text = &mask_codes(text);
    // かっこの中は「・」「、」で分け、数字の無い分（年齢などでない分）を伏せる（「応募者（〇〇・28歳）」）。
    let text = PERSON_PAREN.replace_all(text, |c: &regex::Captures| {
        let inner = &c[2];
        let has_digit = |x: &str| x.chars().any(|ch| ch.is_ascii_digit() || ch.is_numeric());
        if inner == "名前" {
            return c[0].to_string();
        }
        if !has_digit(inner) {
            return format!("{}（名前）", &c[1]);
        }
        let parts: Vec<String> = inner
            .split_inclusive(['・', '、', ','])
            .map(|seg| {
                let sep: String = seg
                    .chars()
                    .filter(|ch| matches!(ch, '・' | '、' | ','))
                    .collect();
                let body = seg.trim_end_matches(['・', '、', ',']);
                if body.is_empty() || has_digit(body) || matches!(body, "男性" | "女性" | "名前")
                {
                    seg.to_string()
                } else {
                    format!("名前{sep}")
                }
            })
            .collect();
        format!("{}（{}）", &c[1], parts.concat())
    });
    let text = PERSON_COLON.replace_all(&text, |c: &regex::Captures| {
        let name = &c[3];
        if APPLICANT_TALK.is_match(name)
            || [
                "未定", "不明", "調整", "確認", "日程", "連絡", "複数", "多数",
            ]
            .iter()
            .any(|w| name.contains(w))
            || internal.is_full_name(name)
        {
            c[0].to_string()
        } else {
            format!("{}{}（名前）", &c[1], &c[2])
        }
    });
    let text = HONORIFIC
        .replace_all(&text, |c: &regex::Captures| {
            let whole = c.get(0).expect("match");
            let name = &c[1];
            let suffix = &c[2];
            let last = name.rsplit([' ', '　']).next().unwrap_or(name);
            let next = text[whole.end()..].chars().next();
            if not_honorific(suffix, next)
                || NOT_NAMES.iter().any(|w| last == *w || last.ends_with(w))
                || internal.is_full_name(name)
            {
                c[0].to_string()
            } else {
                format!("（名前）{suffix}")
            }
        })
        .into_owned();
    mask_bare_names(&text, internal)
}

/// 会議番号・パスコード・パスワードの値と、Zoom の URL を伏せる。全角の英数字も見る。
/// 迷うときは伏せる。値でないと言い切れる日付・金額・電話番号だけを残す（`not_a_code`）。
fn mask_codes(text: &str) -> String {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:https?://)?[a-z0-9.\-]*zoom\.(?:us|com)/[!-~]*").expect("regex")
    });
    // 1: 言葉、2: つなぎ（「は」「：」「（」など）、3: 値、4: 値の続き（空白で区切った番号）。
    static CODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(パスコード|パスワード|passcode|password|(?-u:\b)pwd?|ｐｗ",
            r"|(?:ミーティング|会議|zoom|meeting)[ 　の]?(?:id|ｉｄ|番号|number))",
            r"((?:\s|は|が|を|の|[:：=＝「『（(【、,，→]){0,6})",
            r"([0-9a-z０-９ａ-ｚ#$%&*+@?!_][!-~０-９ａ-ｚ－‐−]*)",
            r"((?:[ 　][0-9０-９]{3,5})*)",
        ))
        .expect("regex")
    });
    // 「パスワードを「架空1234」に」「パスワード（かくう・小文字）」のような、かっこの中の日本語まじりの値。
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)((?:パスコード|パスワード|passcode|password|(?-u:\b)pwd?|ｐｗ)",
            r"(?:\s|は|が|を|の|[:：=＝、,，→]){0,6}[「『（(【])([^「」『』（）()【】\n]{1,40})([」』）)】])",
        ))
        .expect("regex")
    });
    let text = URL.replace_all(text, "（Zoom の URL）");
    let text = QUOTED.replace_all(&text, |c: &regex::Captures| {
        // 「（後日共有）」「（担当が設定したもの）」のような説明は残す。英数字があれば値とみなす。
        let note = [
            "設定", "共有", "確認", "管理", "変更", "発行", "不明", "後日", "別途", "忘れ",
        ]
        .iter()
        .any(|w| c[2].contains(w));
        if (note && !c[2].nfkc().any(|ch| ch.is_ascii_alphanumeric())) || &c[2] == "Zoom の URL" {
            c[0].to_string()
        } else {
            format!("{}（伏せました）{}", &c[1], &c[3])
        }
    });
    CODE.replace_all(&text, |c: &regex::Captures| {
        let (label, sep, value, mut more) = (&c[1], &c[2], &c[3], &c[4]);
        let after = &text[c.get(0).expect("match").end()..];
        let mut rest = "";
        // 「パスコード: 123456 2026年1月」の「2026」は、番号の続きではない。
        if after.starts_with(['年', '円']) {
            if let Some(i) = more.rfind([' ', '　']) {
                (more, rest) = more.split_at(i);
            }
        }
        let after = if rest.is_empty() { after } else { rest };
        if is_code(sep, value, more, after) {
            format!("{label}{sep}（伏せました）{rest}")
        } else {
            c[0].to_string()
        }
    })
    .into_owned()
}

/// 「パスワード」などの言葉の後ろの文字が、伏せる値か。
fn is_code(sep: &str, value: &str, more: &str, after: &str) -> bool {
    let value = value.nfkc().collect::<String>();
    if value.chars().count() + more.chars().count() < 4 {
        return false; // 「パスワードは17時以降に」
    }
    let marked = sep.contains([':', '：', '=', '＝', '「', '『', '（', '(', '【', '→']);
    if value.chars().any(|ch| ch.is_ascii_digit()) {
        return !(more.is_empty() && not_a_code(&value, after, marked));
    }
    // 英字だけのもの。「パスワードは AirWork の画面で」は値ではない。
    let service = [
        "airwork", "zoom", "indeed", "hubspot", "google", "gmail", "line", "excel",
    ]
    .contains(&value.to_lowercase().as_str());
    let ends = after.is_empty()
        || ["です", "でした", "。", "に変更", "に設定"]
            .iter()
            .any(|w| after.starts_with(w));
    !service && (marked || ends)
}

/// 値でないと言い切れる、日付・金額・電話番号。
/// 日付と電話番号は、「：」やかっこで示されていれば値かもしれないので、伏せる側に倒す。
fn not_a_code(value: &str, after: &str, marked: bool) -> bool {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:20\d\d[/-])?(?:1[0-2]|0?[1-9])/(?:3[01]|[12]\d|0?[1-9])$|^20\d\d-(?:1[0-2]|0[1-9])-(?:3[01]|[12]\d|0[1-9])$")
            .expect("regex")
    });
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\d,]+$").expect("regex"));
    static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^20\d\d$").expect("regex"));
    static PHONE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^0\d{1,3}-\d{2,4}-\d{4}$").expect("regex"));
    (AMOUNT.is_match(value) && after.starts_with('円'))
        || (YEAR.is_match(value) && after.starts_with('年'))
        || (!marked && DATE.is_match(value))
        || (!marked
            && PHONE.is_match(value)
            && ["に電話", "へ電話", "に連絡", "へ連絡"]
                .iter()
                .any(|w| after.starts_with(w)))
}

/// 応募者の話をしている文（`APPLICANT_TALK`）の中の、敬称の無い姓名を伏せる（「応募者の進捗を確かめ、〇〇〇〇の寮を検討した」）。
/// 姓名とみなすのは、漢字の続きが「姓（社員の姓・よくある姓）＋名 1〜3 字」でちょうど終わるもの。
/// 社員の姓名と同じもの、名の終わりが役職・場所・会社などの字（`NOT_GIVEN_END`）のもの、「本人」「代表」などが続くもの（`NOT_GIVEN_WORDS`）は伏せない。
/// 姓だけ（顧客の担当者を姓で呼ぶ「〇〇が面接に出る」など）は伏せない。
fn mask_bare_names(text: &str, internal: &Internal) -> String {
    let mut surnames: Vec<&str> = COMMON_SURNAMES
        .iter()
        .copied()
        .chain(internal.surnames.iter().map(String::as_str))
        .collect();
    surnames.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
    let mut out = String::with_capacity(text.len());
    for sentence in text.split_inclusive(['。', '\n']) {
        if !APPLICANT_TALK.is_match(sentence) {
            out.push_str(sentence);
            continue;
        }
        let masked = KANJI_RUN.replace_all(sentence, |c: &regex::Captures| {
            let run = &c[0];
            let n = run.chars().count();
            // いちばん長く一致する姓で見る（「久保田」を「久保」＋名 1 字と読まない）。
            let is_name = surnames
                .iter()
                .find(|s| run.starts_with(**s))
                .is_some_and(|s| {
                    let rest = &run[s.len()..];
                    (1..=3).contains(&(n - s.chars().count()))
                        && !rest
                            .chars()
                            .last()
                            .is_some_and(|ch| NOT_GIVEN_END.contains(ch))
                        && !NOT_GIVEN_WORDS.iter().any(|w| rest.contains(w))
                });
            if is_name && !APPLICANT_TALK.is_match(run) && !internal.is_full_name(run) {
                "（名前）".to_string()
            } else {
                run.to_string()
            }
        });
        out.push_str(&masked);
    }
    out
}

/// 予定を書いただけの文（「25日10時に打ち合わせを行う」）。やることではないので期限切れにしない。
static EVENT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"打ち合わせ|打合せ|ミーティング|MTG|会食|面接|面談|見学|訪問|出席").expect("regex")
});
static ACTION_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"送|確認|連絡|作成|修正|共有|提出|回答|更新|準備|依頼|調整|案内|電話|返信|登録|反映|検討",
    )
    .expect("regex")
});
pub(crate) fn is_event(text: &str) -> bool {
    EVENT_WORDS.is_match(text) && !ACTION_WORDS.is_match(text)
}

/// 文字の 2 つ組の重なり（短い方の長さで割る）。
fn overlap(a: &str, b: &str) -> f64 {
    let grams = |s: &str| -> HashSet<(char, char)> {
        let cs: Vec<char> = s.nfkc().filter(|c| !c.is_whitespace()).collect();
        cs.windows(2).map(|w| (w[0], w[1])).collect()
    };
    let (x, y) = (grams(a), grams(b));
    let n = x.len().min(y.len());
    if n == 0 {
        return 0.0;
    }
    x.intersection(&y).count() as f64 / n as f64
}

// ───────── 終わった手がかり ─────────

static LISTING_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"求人|原稿|掲載|公開|給与|職種|タイトル|写真|画像|本文|展開|修正版|刷新|差し替")
        .expect("regex")
});
static SEND_WORDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"送|メール|共有|資料|案内").expect("regex"));
// 「電話ワーク」のような商品名を電話の約束と読まないよう、電話の後ろの形を決める。
static CALL_WORDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"電話(?:を|で|し|する|連絡|確認|が)|架電|折り返").expect("regex"));

/// 取引のその後の記録（終わった手がかりを探す材料）。
#[derive(Clone, Debug, Default)]
pub(crate) struct Trail {
    /// (日, 求人名, 変わった項目)
    pub(crate) listing_changes: Vec<(NaiveDate, String, Vec<&'static str>)>,
    /// 求人の変更の記録を読めているか（読めていなければ、求人の約束は「確かめてください」のまま）。
    pub(crate) listing_changes_known: bool,
    /// (日, 送った?, 種類, 件名)
    pub(crate) mails: Vec<(NaiveDate, bool, String, String)>,
    /// (日, 発信?, 秒)
    pub(crate) calls: Vec<(NaiveDate, bool, Option<f64>)>,
    /// 開いた MTG の日（`held_days`）。次の MTG の後のメールは、その MTG のメールとみなす。
    pub(crate) held: Vec<NaiveDate>,
}

/// 送る約束の手がかりにするメールの件名（打ち合わせの約束でないとき）。何かを送ったと読める件名だけ。
static SENT_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"御礼|お礼|資料|送付|共有|案内|アンケート|データ|求人|原稿|見積").expect("regex")
});

fn md(d: NaiveDate) -> String {
    format!("{}/{}", d.month(), d.day())
}

static MEETING_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"打ち合わせ|打合せ|ミーティング|MTG|日程|会食|予約").expect("regex")
});

/// 相手が応募者・候補者（またはだれか分からない人）の約束。顧客への電話・メールは手がかりにしない。
static TO_PERSON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"応募者|候補者|求職者|内定者|入社予定者|（名前）").expect("regex")
});
/// 止める・終える約束。本文・求人名の変更では、止めたかは分からない。
static STOP_WORDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"停止|止め|終了|取り下げ|非公開|削除|掲載をやめ").expect("regex"));

/// 約束 1 件の、終わった手がかり。見つからなければ None。弊社の約束だけを見る（お客様の約束は分からない）。
/// 手がかりを探すのは、決まった日から期限まで（期限が無ければ `EVIDENCE_DAYS` 日）。期限の後の記録は使わない。
/// はっきりしないときは手がかりにしない（終わっていない作業を「記録あり」と見せないため）。
/// - 求人の約束: その間に、取引の求人の本文・給与・求人名が変わった記録（直近 7 日の分だけ）。
///   止める約束は使わない。約束の文に職種の言葉があれば、変わった求人名の職種が同じときだけ。
/// - 送る約束: その間に送ったメール。打ち合わせの案内の約束なら案内のメールも、そうでなければ
///   打ち合わせの後のメール（御礼など）だけ（シートのメールは打ち合わせと応募の報告の種類しか無いため）。
/// - 電話の約束: その間に（決まった日より後に）かけた、30 秒以上の電話。
/// - 相手が応募者・候補者・名前を伏せた人の約束では、メールも電話も手がかりにしない（記録は顧客とのもの）。
/// - 議事の約束では、MTG の当日のメール（御礼のメール）は手がかりにしない（約束の中身を送ったかは分からない）。
fn evidence_of(
    text: &str,
    who: Who,
    said: NaiveDate,
    due: Option<NaiveDate>,
    from: ItemFrom,
    trail: &Trail,
) -> Option<String> {
    if !matches!(who, Who::Ours | Who::Both) {
        return None;
    }
    let end = due
        .filter(|d| *d >= said)
        .unwrap_or(said + Days::new(EVIDENCE_DAYS));
    let in_window = |d: NaiveDate| d >= said && d <= end;
    if LISTING_WORDS.is_match(text) && !STOP_WORDS.is_match(text) {
        let want = super::occupation::of_text(text);
        if let Some((d, title, fields)) = trail
            .listing_changes
            .iter()
            .filter(|(d, _, _)| in_window(*d))
            .filter(|(_, title, _)| {
                want.as_ref()
                    .is_none_or(|w| super::occupation::of_text(title).as_ref() == Some(w))
            })
            .max_by_key(|(d, _, _)| *d)
        {
            return Some(format!(
                "{} に求人「{}」の{}が変わった記録があります",
                md(*d),
                title,
                fields.join("・")
            ));
        }
    }
    if TO_PERSON.is_match(text) {
        return None;
    }
    if SEND_WORDS.is_match(text) {
        let meeting = MEETING_WORDS.is_match(text);
        // 決まった日の後の、次の MTG。その日からのメールは次の MTG のもの。
        let next_mtg = trail
            .held
            .iter()
            .copied()
            .filter(|h| {
                *h > said && (from == ItemFrom::Call || (*h - said).num_days() > SAME_MTG_DAYS)
            })
            .min();
        if let Some((d, _, kind, subject)) = trail
            .mails
            .iter()
            .filter(|(d, sent, kind, subject)| {
                in_window(*d)
                    && next_mtg.is_none_or(|n| *d < n)
                    && !(from == ItemFrom::Minutes && *d == said)
                    && *sent
                    && ((meeting && kind.starts_with("MTG") && kind != "MTG実施")
                        || (kind == "MTG実施" && SENT_SUBJECT.is_match(subject)))
            })
            .min_by_key(|(d, ..)| *d)
        {
            return Some(format!(
                "{} に送ったメールがあります（{}「{}」）",
                md(*d),
                kind,
                subject
            ));
        }
    }
    if CALL_WORDS.is_match(text) {
        if let Some((d, _, secs)) = trail
            .calls
            .iter()
            .filter(|(d, out, secs)| {
                *d > said && in_window(*d) && *out && secs.is_some_and(|s| s >= 30.0)
            })
            .min_by_key(|(d, ..)| *d)
        {
            return Some(format!(
                "{} に電話をかけた記録があります（{} 秒）",
                md(*d),
                secs.unwrap_or(0.0) as i64
            ));
        }
    }
    None
}

// ───────── 取引ごとのカード ─────────

/// カードに使う取引の値。
#[derive(Clone, Debug, Default)]
pub(crate) struct DealIn {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) company: String,
    pub(crate) owner_id: String,
    pub(crate) owner_name: String,
    pub(crate) action_date: Option<NaiveDate>,
}

fn date_of(v: &Value) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(v.as_str()?, "%Y-%m-%d").ok()
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("").trim()
}

fn zoom_recording_url(uuid: &str) -> String {
    format!(
        "https://zoom.us/recording/management/detail?meeting_id={}",
        urlencoding::encode(uuid)
    )
}
fn call_url(id: &str) -> String {
    format!(
        "{PORTAL}/{}/record/0-48/{id}",
        crate::hubspot::deep_link::hubspot_portal_id()
    )
}
fn mail_url(id: &str) -> String {
    format!(
        "{PORTAL}/{}/record/0-49/{id}",
        crate::hubspot::deep_link::hubspot_portal_id()
    )
}
pub(crate) fn page_url(deal: &str) -> String {
    format!("/app/job-copy?deal={deal}")
}

/// 3-4（external の決まり）用。取引のカードから「決まったこと」を一覧にして返す。
/// 文面は `card` の中で `mask_names` を通した伏せ済みの文（応募者・顧客の担当者の名前は出さない）。
/// 対象を絞る（弊社の分・期限があるものだけ）のは、受け取る側（`flow::external`）の役目。
pub(crate) fn promises_of(card: &DealCard) -> Vec<crate::flow::external::ExternalPromise> {
    use crate::flow::external::{ExternalPromise, ExternalWho};
    card.items
        .iter()
        .map(|i| ExternalPromise {
            deal_id: card.deal_id.clone(),
            deal_name: card.deal_name.clone(),
            text: i.text.clone(),
            who: match i.who {
                Who::Ours => ExternalWho::Ours,
                Who::Customer => ExternalWho::Customer,
                Who::Both => ExternalWho::Both,
                Who::Unknown => ExternalWho::Unknown,
            },
            due: i.due.clone(),
            said_on: i.said_on.clone(),
            from_minutes: matches!(i.from, ItemFrom::Minutes),
            evidence: i.evidence.clone(),
            event: i.event,
            old: i.old,
            due_next_mtg: i.due_next_mtg,
            mark: i.mark.clone(),
            quote: i.quote.clone(),
            link: i.link.clone(),
            link_label: i.link_label.clone(),
            stale: i.stale.clone(),
            assignee: None,
            as_of: None,
        })
        .collect()
}

/// 手元の記録の時刻（変わっていなければ、組み立て直さない）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromiseStamp {
    deals: std::time::Instant,
    sheets: [std::time::Instant; 4],
    /// 電話の要約（手元に無ければ None）
    pub(crate) summary: Option<std::time::Instant>,
    today: NaiveDate,
}

/// 取引の一覧とシートを取り直す。(全部読めたか, 電話の要約を読めたか) を返す。
pub(crate) async fn refresh_promise_sources(service: &JobReadService) -> (bool, bool) {
    let sheets = async {
        match crate::handlers::call_quality::routes::cq_state() {
            Ok(cq) => cs::refresh_for_morning(&cq.client, &cq.store).await,
            Err(_) => (false, false),
        }
    };
    let (deals, (sheets, phone)) = tokio::join!(owner_todo::refresh_and_wait(service), sheets);
    (deals && sheets && phone, phone)
}

/// 電話の要約が手元に無いときだけ読む。手元にある・シートの設定が無いときは `None`、読みに行ったら読めたかを返す。
pub(crate) async fn load_phone_if_missing() -> Option<bool> {
    let cq = crate::handlers::call_quality::routes::cq_state().ok()?;
    cs::load_call_summary_if_missing(&cq.client, &cq.store).await
}

/// 約束の一覧（`only` があればその取引だけ）。画面と同じ記録・同じ組み立てから作る。
///
/// **手元の値だけを使い、期限を過ぎていても取りに行かない**（取り直しは [`refresh_promise_sources`] と、
/// 人が画面を開いたとき）。`since` と同じ時刻の記録なら、組み立てずに `None` を返す。
/// 電話の要約が手元に無いときは議事の分だけを返し、`PromiseStamp::summary` を `None` にする
/// （「電話の約束は無い」とは限らない）。
pub(crate) async fn promises(
    service: &JobReadService,
    only: Option<&str>,
    since: Option<&PromiseStamp>,
) -> Result<Option<(Vec<crate::flow::external::ExternalPromise>, PromiseStamp)>, ToolError> {
    let today = today();
    let Some((read_at, snapshot)) = owner_todo::held(service).await.filter(|(_, s)| s.complete)
    else {
        return Err(ToolError::Preparing);
    };
    let Some(owners) = owner_todo::held_owners(service).await else {
        return Err(ToolError::Preparing);
    };
    let cq = crate::handlers::call_quality::routes::cq_state()
        .map_err(|_| ToolError::Cannot("コンサルKPI のシートが設定されていません".into()))?;
    let sheets = cs::held(&cq.store)
        .await
        .ok_or_else(|| ToolError::Cannot("コンサルKPI のシートがまだ手元にありません".into()))?;
    let summary = cs::held_call_summary(&cq.store).await;
    let stamp = PromiseStamp {
        deals: read_at,
        sheets: [
            &sheets.mtg,
            &sheets.call,
            &sheets.mail_history,
            &sheets.zoom_mtg,
        ]
        .map(|s| s.fetched_at),
        summary: summary.as_ref().map(|s| s.fetched_at),
        today,
    };
    if since == Some(&stamp) {
        return Ok(None);
    }
    let deals: Vec<DealIn> = snapshot
        .deals
        .iter()
        .filter(|(id, d)| active(d) && only.is_none_or(|o| o == id.as_str()))
        .map(|(id, d)| DealIn {
            id: id.clone(),
            name: d.record.value("dealname").unwrap_or("").to_string(),
            ..Default::default()
        })
        .collect();
    if deals.is_empty() {
        return Ok(Some((vec![], stamp)));
    }
    let assigned: BTreeSet<&str> = snapshot
        .deals
        .values()
        .filter(|d| active(d))
        .filter_map(|d| d.assignment.consultant.as_deref())
        .collect();
    let consultant_of: HashMap<String, (String, String)> = deals
        .iter()
        .filter_map(|d| {
            let id = snapshot
                .deals
                .get(&d.id)?
                .assignment
                .consultant
                .as_deref()?;
            // 退職した人は担当にしない (見張り役が、確かめたマネージャーか代わりの宛先に出す。D193)
            let o = owners.iter().find(|o| o.id == id && !o.is_archived())?;
            Some((d.id.clone(), (o.email().to_string(), o.name.clone())))
        })
        .collect();
    let staff: Vec<String> = owners
        .iter()
        .filter(|o| assigned.contains(o.id.as_str()))
        .map(|o| o.name.clone())
        .collect();
    let listing = listing_changes(service).await;
    let minutes_at = read_time(sheets.mtg.fetched_at);
    let calls_at = stamp.summary.map(read_time);
    let list = tokio::task::spawn_blocking(move || {
        let internal = internal_of(&staff, &sheets);
        deals
            .iter()
            .flat_map(|d| {
                let mut found = promises_of(&card_of(
                    d,
                    vec![],
                    &sheets,
                    summary.as_deref(),
                    listing.as_ref(),
                    &internal,
                    today,
                ));
                for p in &mut found {
                    p.assignee = consultant_of.get(&d.id).cloned();
                    p.as_of = if p.from_minutes {
                        Some(minutes_at.clone())
                    } else {
                        calls_at.clone()
                    };
                }
                found
            })
            .collect()
    })
    .await
    .map_err(|_| ToolError::Cannot("取引の記録を組み立てられませんでした".into()))?;
    Ok(Some((list, stamp)))
}

/// 約束の材料が、いつの分まであるか（電話の要約・MTG の議事）。材料が増えていないことに気づけるように。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SourceDays {
    /// 要約の文がある、いちばん新しい電話の日（日本時間）
    pub(crate) summary: Option<NaiveDate>,
    /// 議事（抽出ややること）がある、いちばん新しい MTG の日
    pub(crate) minutes: Option<NaiveDate>,
}

/// 手元の記録から [`SourceDays`] を数える。期限を過ぎていても取りに行かない。
pub(crate) async fn promise_source_days() -> SourceDays {
    let Ok(cq) = crate::handlers::call_quality::routes::cq_state() else {
        return SourceDays::default();
    };
    let sheets = cs::held(&cq.store).await;
    let summary = cs::held_call_summary(&cq.store).await;
    tokio::task::spawn_blocking(move || {
        source_days(sheets.as_ref().map(|s| &*s.mtg), summary.as_deref())
    })
    .await
    .unwrap_or_default()
}

/// 議事があるとみなす欄（案件の詳細の「抽出済み」と同じ）
const MINUTES_COLUMNS: [&str; 5] = [
    "抽出",
    "やること",
    "顧客の懸念",
    "前向きシグナル",
    "リスク判定",
];

pub(crate) fn source_days(
    mtg: Option<&crate::handlers::call_quality::sheets::SheetData>,
    summary: Option<&crate::handlers::call_quality::sheets::SheetData>,
) -> SourceDays {
    let summary = summary.and_then(|sh| {
        let c = sh.cols();
        sh.rows
            .iter()
            .filter(|r| !c.get(r, "summary").trim().is_empty())
            .filter_map(|r| cs::call_date_jst(c.get(r, "ts")))
            .max()
    });
    let minutes = mtg.and_then(|sh| {
        let c = sh.cols();
        sh.rows
            .iter()
            .filter(|r| {
                MINUTES_COLUMNS
                    .iter()
                    .any(|k| !c.get(r, k).trim().is_empty())
            })
            .filter_map(|r| cs::date10(c.get(r, "開催日")))
            .max()
    });
    SourceDays { summary, minutes }
}

/// 記録を読んだ時刻（日本時間、`MM/DD HH:MM`）。
fn read_time(at: std::time::Instant) -> String {
    let ago = chrono::Duration::from_std(at.elapsed()).unwrap_or_default();
    (Utc::now() + chrono::Duration::hours(9) - ago)
        .format("%m/%d %H:%M")
        .to_string()
}

/// 直近 7 日に変わった求人（取引 → (日, 求人名, 項目)）。集計が無ければ None。読み直しは始めない。
type ListingChanges = HashMap<String, Vec<(NaiveDate, String, Vec<&'static str>)>>;

async fn listing_changes(service: &JobReadService) -> Option<ListingChanges> {
    let (_, by) = super::super::recent_changes::changes_by_deal(service).await?;
    Some(
        by.into_iter()
            .map(|(deal, v)| {
                let rows = v
                    .into_iter()
                    .map(|c| {
                        let title = c.title.unwrap_or_else(|| format!("番号 {}", c.listing_id));
                        (jst(c.at).0, title, c.fields)
                    })
                    .collect();
                (deal, rows)
            })
            .collect(),
    )
}

/// 社内の人の名前（コンサル担当と、MTG のホスト）。
fn internal_of(staff: &[String], sheets: &cs::Sheets) -> Internal {
    let mtg = &sheets.mtg;
    Internal::new(
        staff
            .iter()
            .map(String::as_str)
            .chain(mtg.rows.iter().map(|r| mtg.get(r, "ホスト氏名"))),
    )
}

/// 取引 1 件の記録を読み、カードにする。
fn card_of(
    deal: &DealIn,
    upcoming: Vec<Upcoming>,
    sheets: &cs::Sheets,
    summary: Option<&crate::handlers::call_quality::sheets::SheetData>,
    listing: Option<&ListingChanges>,
    internal: &Internal,
    today: NaiveDate,
) -> DealCard {
    let detail = cs::deal_detail::build_deal_detail(sheets, summary, Some(&deal.id), None, today);
    let events = detail["events"].as_array().cloned().unwrap_or_default();
    let changes = listing.map(|m| m.get(&deal.id).map_or(&[][..], Vec::as_slice));
    card(deal, upcoming, &events, changes, internal, today)
}

/// 取引の出来事（`cs_dashboard::deal_detail` の `events`。新しい順）から、カードを作る。
pub(crate) fn card(
    deal: &DealIn,
    upcoming: Vec<Upcoming>,
    events: &[Value],
    listing: Option<&[(NaiveDate, String, Vec<&'static str>)]>,
    internal: &Internal,
    today: NaiveDate,
) -> DealCard {
    // 開いた MTG（録画・Zoom の開催記録・メールの推定）の日。今日より後は数えない。
    let held = held_days(events, today);
    let last_mtg = held.iter().map(|(d, _)| *d).max();
    let mut trail = Trail {
        listing_changes: listing.map(<[_]>::to_vec).unwrap_or_default(),
        listing_changes_known: listing.is_some(),
        held: held.iter().map(|(d, _)| *d).collect(),
        ..Default::default()
    };
    for e in events {
        let Some(d) = date_of(&e["date"]) else {
            continue;
        };
        match s(e, "kind") {
            "email" => trail.mails.push((
                d,
                s(e, "direction") == "送った",
                s(e, "mail_type").to_string(),
                s(e, "subject").to_string(),
            )),
            "call" => trail.calls.push((
                d,
                s(e, "direction") == "outbound",
                e["duration_sec"].as_f64(),
            )),
            _ => {}
        }
    }

    let mut items = Vec::new();
    // ---- 議事 ----
    let minutes = events
        .iter()
        .filter(|e| s(e, "kind") == "mtg")
        .filter(|e| e["promises"].as_array().is_some_and(|a| !a.is_empty()))
        .filter_map(|e| Some((date_of(&e["date"])?, e)))
        .filter(|(d, _)| *d <= today && (today - *d).num_days() <= MINUTES_MAX_AGE)
        .max_by_key(|(d, _)| *d);
    let older_minutes = events
        .iter()
        .filter(|e| {
            s(e, "kind") == "mtg" && e["promises"].as_array().is_some_and(|a| !a.is_empty())
        })
        .filter_map(|e| date_of(&e["date"]))
        .filter(|d| *d <= today)
        .max();
    // 議事の後に MTG が 2 回以上あれば、その議事の約束は古いので並べない（仮の決まり）。
    // 数えるのは録画・Zoom の開催記録で分かる MTG だけ（メールからの推定は説明に添えるだけ）。
    // 議事の MTG と同じ MTG とみなす日（`SAME_MTG_DAYS` 日以内）は数えない。
    let after = |d: NaiveDate, fact: bool| -> Vec<NaiveDate> {
        held.iter()
            .filter(|(h, f)| *f == fact && (*h - d).num_days() > SAME_MTG_DAYS)
            .map(|(h, _)| *h)
            .collect()
    };
    let later_days = |d: NaiveDate| after(d, true);
    let too_old = minutes
        .filter(|(d, _)| later_days(*d).len() >= 2)
        .map(|(d, _)| d);
    let minutes = minutes.filter(|(d, _)| later_days(*d).len() < 2);
    let (minutes_date, minutes_note) = match minutes {
        Some((d, e)) => {
            let later = later_days(d);
            let guessed = after(d, false);
            let join = |v: &[NaiveDate]| v.iter().map(|x| md(*x)).collect::<Vec<_>>().join("・");
            let stale = match (later.is_empty(), guessed.is_empty()) {
                (true, true) => None,
                (false, true) => Some(format!(
                    "この議事の後に MTG（{}）がありますが、その議事はありません。そこで変わったかもしれません",
                    join(&later)
                )),
                (false, false) => Some(format!(
                    "この議事の後に MTG（{}。メールからの推定では {} も）がありますが、その議事はありません。そこで変わったかもしれません",
                    join(&later),
                    join(&guessed)
                )),
                (true, false) => Some(format!(
                    "メールからの推定では、この議事の後に MTG（{}）があったかもしれません。そこで変わったかもしれません",
                    join(&guessed)
                )),
            };
            let decided: Vec<(&str, &str)> = e["decided"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|x| (s(x, "point"), s(x, "quote")))
                .filter(|(_, q)| !q.is_empty())
                .collect();
            let uuid = s(e, "uuid");
            for p in e["promises"].as_array().into_iter().flatten() {
                let text = s(p, "task").to_string();
                let who_raw = s(p, "owner").to_string();
                let who = who_of_owner(&who_raw, internal);
                let due_raw = s(p, "due").to_string();
                // 期限は、原文があっても「次回」なら次の MTG の日に読む。
                let due = read_due(&due_raw, d);
                // 引用: 同じことを言っている「決めた打ち手」の発言（重なりが 5 割以上）。無ければ出さない。
                let quote = decided
                    .iter()
                    .map(|(point, q)| (overlap(&text, point), *q))
                    .filter(|(o, _)| *o >= 0.5)
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, q)| q.to_string());
                items.push(item(
                    ItemFrom::Minutes,
                    d,
                    text,
                    who,
                    who_raw,
                    due,
                    due_raw,
                    quote,
                    None,
                    (!uuid.is_empty()).then(|| zoom_recording_url(uuid)),
                    "Zoom の録画",
                    stale.clone(),
                    &trail,
                    internal,
                    today,
                ));
            }
            // 畳んだ古い宿題の外（カードの上の行）にも出す。
            let note = match (later.is_empty(), guessed.is_empty()) {
                (true, true) => String::new(),
                (false, true) => format!(
                    "その後の MTG（{}）は議事がありません。そこで決まったことは出ていません。",
                    join(&later)
                ),
                (false, false) => format!(
                    "その後の MTG（{}。メールからの推定では {} も）は議事がありません。そこで決まったことは出ていません。",
                    join(&later),
                    join(&guessed)
                ),
                (true, false) => format!(
                    "メールからの推定では、その後にも MTG（{}）があったかもしれません。その議事はありません。",
                    join(&guessed)
                ),
            };
            (Some(d.to_string()), note)
        }
        None => {
            let note = match (last_mtg, older_minutes) {
                (_, Some(o)) if too_old == Some(o) => format!(
                    "議事がある最後の MTG は {}ですが、その後に MTG が {} 回あり、どれも議事がありません。古いので、その約束は出していません。電話の要約から拾えたものだけを出しています",
                    md(o),
                    later_days(o).len()
                ),
                (_, Some(o)) => format!(
                    "{} 日以内の MTG の議事がありません（議事がある最後の MTG は {}）。電話の要約から拾えたものだけを出しています",
                    MINUTES_MAX_AGE,
                    o
                ),
                (Some(l), None) => format!(
                    "前の MTG（{}）の議事がありません。電話の要約から拾えたものだけを出しています",
                    md(l)
                ),
                (None, None) => {
                    "MTG の記録がありません。電話の要約から拾えたものだけを出しています".to_string()
                }
            };
            (None, note)
        }
    };

    // ---- 電話の要約の「次にやること」 ----
    let since = last_mtg
        .filter(|d| (today - *d).num_days() <= MINUTES_MAX_AGE)
        .unwrap_or(today - Days::new(CALL_LOOKBACK as u64));
    let mut n_calls = 0;
    let mut unsummarized_calls = Vec::new();
    let mut unsummarized_count = 0;
    for e in events.iter().filter(|e| s(e, "kind") == "call") {
        let Some(d) = date_of(&e["date"]) else {
            continue;
        };
        if d < since || d > today {
            continue;
        }
        let secs = e["duration_sec"].as_f64();
        // 要約の行が無い・要約に失敗して中身が空の電話。
        let no_summary = e["summary"].is_null()
            || (s(&e["summary"], "summary").is_empty()
                && s(&e["summary"], "next_action").is_empty());
        if no_summary && secs.is_some_and(|x| x >= UNSUMMARIZED_SEC) {
            unsummarized_count += 1;
            if unsummarized_calls.len() < MAX_CALLS {
                let id = s(e, "call_id");
                unsummarized_calls.push(CallRef {
                    date: d.to_string(),
                    secs: secs.unwrap_or(0.0) as u32,
                    link: (!id.is_empty()).then(|| call_url(id)),
                });
            }
            continue;
        }
        let next = s(&e["summary"], "next_action");
        if next.is_empty() {
            continue;
        }
        // 要約のある電話を上限まで拾ったら、文は拾わない。要約の無い電話は数え続ける
        // （ここで抜けると、それより古い要約の無い電話が数えられない）。
        if n_calls >= MAX_CALLS {
            continue;
        }
        n_calls += 1;
        let call_id = s(e, "call_id");
        let summary = s(&e["summary"], "summary");
        for sentence in call_next_sentences(next) {
            let who = who_of_sentence(sentence, internal);
            let due = read_due(sentence, d);
            items.push(item(
                ItemFrom::Call,
                d,
                sentence.to_string(),
                who,
                String::new(),
                due,
                String::new(),
                None,
                (!summary.is_empty()).then(|| summary.to_string()),
                (!call_id.is_empty()).then(|| call_url(call_id)),
                "HubSpot の通話",
                None,
                &trail,
                internal,
                today,
            ));
        }
    }

    // ---- メール（件名だけ） ----
    let mut mails = Vec::new();
    let mut applicant_mails = 0;
    for e in events.iter().filter(|e| s(e, "kind") == "email") {
        let Some(d) = date_of(&e["date"]) else {
            continue;
        };
        if d < since || d > today {
            continue;
        }
        if s(e, "mail_type") == "応募の報告" {
            applicant_mails += 1;
            continue;
        }
        if mails.len() >= MAX_MAILS {
            continue;
        }
        let id = s(e, "mail_id");
        mails.push(MailRef {
            date: d.to_string(),
            direction: if s(e, "direction") == "送った" {
                "sent"
            } else {
                "received"
            }
            .into(),
            kind: s(e, "mail_type").to_string(),
            subject: mask_names(s(e, "subject"), internal),
            subject_hidden: false,
            link: (!id.is_empty()).then(|| mail_url(id)),
        });
    }

    DealCard {
        deal_id: deal.id.clone(),
        deal_name: deal.name.clone(),
        company: deal.company.clone(),
        owner_name: deal.owner_name.clone(),
        hubspot_url: deal_url(&deal.id),
        page_url: page_url(&deal.id),
        upcoming,
        last_mtg: last_mtg.map(|d| d.to_string()),
        minutes_date,
        minutes_note,
        items,
        hidden_items: None,
        mails,
        applicant_mails,
        unsummarized_calls,
        unsummarized_count,
        indeed: None,
    }
}

/// 開いた MTG の日（古い順）と、録画・Zoom の開催記録で分かるか（false はメールからの推定だけ）。
/// 録画・Zoom の開催記録を先に取り、メールからの推定は、それと `SAME_MTG_DAYS` 日以内なら同じ MTG とみなして除く。
/// 残った日も、前の日から `SAME_MTG_DAYS` 日以内なら 1 回に数える（同じ MTG の記録が別の日に付くことがあるため）。
pub(crate) fn held_days(events: &[Value], today: NaiveDate) -> Vec<(NaiveDate, bool)> {
    let days = |kinds: &[&str]| -> BTreeSet<NaiveDate> {
        events
            .iter()
            .filter(|e| kinds.contains(&s(e, "kind")))
            .filter_map(|e| date_of(&e["date"]))
            .filter(|d| *d <= today)
            .collect()
    };
    let facts = days(&["mtg", "zoom_mtg"]);
    let near_fact = |d: NaiveDate| {
        facts
            .iter()
            .any(|f| (*f - d).num_days().abs() <= SAME_MTG_DAYS)
    };
    let mut all: Vec<(NaiveDate, bool)> = facts.iter().map(|d| (*d, true)).collect();
    all.extend(
        days(&["mail_mtg"])
            .into_iter()
            .filter(|d| !near_fact(*d))
            .map(|d| (d, false)),
    );
    all.sort();
    let mut out: Vec<(NaiveDate, bool)> = Vec::new();
    for (d, fact) in all {
        match out.last_mut() {
            Some((l, f)) if (d - *l).num_days() <= SAME_MTG_DAYS => *f |= fact,
            _ => out.push((d, fact)),
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn item(
    from: ItemFrom,
    said: NaiveDate,
    text: String,
    who: Who,
    who_raw: String,
    due: Due,
    due_raw: String,
    quote: Option<String>,
    basis: Option<String>,
    link: Option<String>,
    link_label: &str,
    stale: Option<String>,
    trail: &Trail,
    internal: &Internal,
    today: NaiveDate,
) -> Item {
    // 伏せ方の決まりや社員の一覧が変わっても、同じ約束は同じ印になるように、伏せる前の文から作る
    let mark = crate::flow::external::short_hash(&text);
    let text = mask_names(&text, internal);
    let due_date = match due {
        Due::Date(d) => Some(d),
        _ => None,
    };
    let evidence =
        evidence_of(&text, who, said, due_date, from, trail).map(|e| mask_names(&e, internal));
    let old = (today - said).num_days() > OLD_DAYS
        || due_date.is_some_and(|d| (today - d).num_days() >= OVERDUE_OLD_DAYS);
    let event = is_event(&text);
    let mut limit = None;
    if matches!(who, Who::Ours | Who::Both) && LISTING_WORDS.is_match(&text) && evidence.is_none() {
        if !trail.listing_changes_known {
            limit = Some("求人の変更の記録を読めていないので、反映されたかは分かりません".into());
        } else if (today - said).num_days() > 7 {
            limit = Some(
                "求人の変更は直近 7 日の分しか見ていません。それより前に直したかは分かりません"
                    .into(),
            );
        }
    }
    Item {
        mark,
        event,
        old,
        limit,
        from,
        said_on: said.to_string(),
        text,
        who,
        who_raw,
        due: due_date.map(|d| d.to_string()),
        due_raw,
        due_next_mtg: due == Due::NextMtg,
        overdue: !event && evidence.is_none() && due_date.is_some_and(|d| d < today),
        state: if evidence.is_some() {
            ItemState::Recorded
        } else {
            ItemState::Check
        },
        evidence,
        quote: quote.map(|q| mask_names(&q, internal)),
        basis: basis.map(|b| mask_names(&b, internal)),
        link,
        link_label: link_label.to_string(),
        stale,
    }
}

// ───────── 予定 ─────────

/// Zoom の予定 1 件（取引に当てる前）。
#[derive(Clone, Debug, Default)]
pub(crate) struct ZoomPlan {
    pub(crate) meeting_id: String,
    pub(crate) topic: String,
    pub(crate) start: DateTime<Utc>,
    pub(crate) host_name: String,
    pub(crate) host_owner_id: String,
}

fn jst(t: DateTime<Utc>) -> (NaiveDate, NaiveTime) {
    let j = (t + chrono::Duration::hours(9)).naive_utc();
    (j.date(), j.time())
}
fn hhmm(t: NaiveTime) -> String {
    format!("{:02}:{:02}", t.hour(), t.minute())
}

/// 取引ごとの予定（日 → 時刻と出どころ）。
pub(crate) type Plans =
    BTreeMap<String, BTreeMap<NaiveDate, (Option<NaiveTime>, Vec<MeetingSource>)>>;

fn add_plan(
    plans: &mut Plans,
    deal: &str,
    day: NaiveDate,
    time: Option<NaiveTime>,
    src: MeetingSource,
) {
    let e = plans
        .entry(deal.to_string())
        .or_default()
        .entry(day)
        .or_insert((None, Vec::new()));
    // 時刻は Zoom を優先し、無ければ議事の時刻。
    if e.0.is_none() || src.kind == SourceKind::Zoom {
        if let Some(t) = time {
            e.0 = Some(t);
        }
    }
    if !e.1.iter().any(|x| x.kind == src.kind) {
        e.1.push(src);
        e.1.sort_by_key(|x| x.kind);
    }
}

static INTERVIEW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"面接|面談|選考").expect("regex"));

/// 応募者との面接・面談の予定か（件名に応募者の名前が入るので、取引に当てず、件名も出さない）。
pub(crate) fn is_interview(topic: &str) -> bool {
    INTERVIEW.is_match(topic)
}

static LEGAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"株式会社|有限会社|合同会社|一般社団法人|社会福祉法人|医療法人社団|医療法人|学校法人|\(株\)|㈱").expect("regex")
});

/// 会社名の比べる部分: 夜の結び付けの鍵から、頭に残った契約の印（「深耕＿」など、最後の「＿」まで）と
/// 法人の種類を除いたもの。
fn name_core(key: &str) -> Vec<char> {
    let tail = key.rsplit(['＿', '_']).next().unwrap_or(key);
    LEGAL
        .replace_all(tail, "")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// 夜の結び付けで当たらなかった予定を、件名の会社名の頭で当てる（MTG の前の知らせだけの決まり。仮）。
/// 件名の会社名と取引名は「会社名＋事業所」で 1 つの鍵になるため、事業所の書き方が片方にしか無いと一致しない。
/// その日に契約期間の中にある見ている取引だけを候補にし（同じ担当を先に、無ければ担当を問わず）、
/// 頭の一致がいちばん長い会社が 1 つに決まり、一致が 3 文字以上かつ短い方の 6 割以上のときだけ当てる。
fn near_name(
    resolver: &Resolver,
    z: &ZoomPlan,
    day: NaiveDate,
    scope: &HashSet<String>,
) -> Option<(usize, String)> {
    // 会社名と事業所を続けて比べる（会社名だけだと、同じ会社の別の工場と区別できない）。
    let (tc, office) = crate::consulting_sync::mail::names::topic_company(&z.topic);
    let topic = name_core(&format!("{tc}{office}"));
    if topic.len() < 3 {
        return None;
    }
    let in_period = |d: &LDeal| {
        let (a, b) = (cs::date10(&d.start), cs::date10(&d.end));
        a.is_some_and(|a| a <= day) && b.is_none_or(|b| day <= b)
    };
    // まず同じ担当の取引から探し、無ければ担当を問わずに探す。
    let same_owner = |d: &LDeal| d.owner == z.host_owner_id;
    pick_near(resolver, &topic, scope, &in_period, Some(&same_owner))
        .map(|i| (i, "件名の会社名と取引名の頭が一致し、担当も同じで、その日に契約期間の中（「MTG の前に」の画面だけの当て方）".to_string()))
        .or_else(|| {
            pick_near(resolver, &topic, scope, &in_period, None).map(|i| {
                (i, "件名の会社名と取引名の頭が一致し、その日に契約期間の中。予定のホストは取引の担当と違います（「MTG の前に」の画面だけの当て方）".to_string())
            })
        })
}

fn pick_near(
    resolver: &Resolver,
    topic: &[char],
    scope: &HashSet<String>,
    in_period: &dyn Fn(&LDeal) -> bool,
    owner: Option<&dyn Fn(&LDeal) -> bool>,
) -> Option<usize> {
    let mut best: Vec<(usize, usize)> = Vec::new();
    for (i, d) in resolver.deals.iter().enumerate() {
        if !scope.contains(&d.id) || !in_period(d) || owner.is_some_and(|f| !f(d)) {
            continue;
        }
        let deal = name_core(&format!("{}{}", d.key.0, d.key.1));
        let lcp = topic
            .iter()
            .zip(deal.iter())
            .take_while(|(a, b)| a == b)
            .count();
        let shorter = topic.len().min(deal.len());
        if lcp < 3 || lcp * 10 < shorter * 6 {
            continue;
        }
        match best.first() {
            Some((_, n)) if *n > lcp => {}
            Some((_, n)) if *n == lcp => best.push((i, lcp)),
            _ => best = vec![(i, lcp)],
        }
    }
    let keys: BTreeSet<&(String, String)> =
        best.iter().map(|(i, _)| &resolver.deals[*i].key).collect();
    if keys.len() != 1 {
        return None;
    }
    // 同じ会社の取引が複数あれば、契約の始まりが新しいもの。
    best.iter()
        .max_by(|a, b| resolver.deals[a.0].start.cmp(&resolver.deals[b.0].start))
        .map(|(i, _)| *i)
}

/// Zoom の予定を取引に当てる。当たらなかったものは (予定, 理由) で返す。面接・面談の予定は数だけ返す。
pub(crate) fn link_zoom(
    plans: &mut Plans,
    zoom: &[ZoomPlan],
    resolver: &Resolver,
    scope: &HashSet<String>,
) -> (Vec<(ZoomPlan, String)>, usize) {
    let mut unlinked = Vec::new();
    let mut interviews = 0;
    for z in zoom {
        if is_interview(&z.topic) {
            interviews += 1;
            continue;
        }
        let (day, time) = jst(z.start);
        let m = Meeting {
            meeting_id: z.meeting_id.clone(),
            topic: z.topic.clone(),
            start_jst: format!("{} {}", day, hhmm(time)),
            host_owner_id: z.host_owner_id.clone(),
            ..Default::default()
        };
        let (pick, mut reason, _) = resolver.resolve(&m, "");
        let pick = pick.or_else(|| {
            let (i, why) = near_name(resolver, z, day, scope)?;
            reason = why;
            Some(i)
        });
        match pick.map(|i| resolver.deals[i].id.clone()) {
            Some(id) if scope.contains(&id) => add_plan(
                plans,
                &id,
                day,
                Some(time),
                MeetingSource {
                    kind: SourceKind::Zoom,
                    detail: format!("Zoom の予定「{}」（{}）", z.topic, z.host_name),
                    how: format!("取引への当て方: {reason}"),
                },
            ),
            Some(_) => {} // ほかの担当・稼働中でない取引の予定
            None => unlinked.push((z.clone(), reason)),
        }
    }
    (unlinked, interviews)
}

/// 議事の「次回の予定」を取引ごとに読む。取引ごとに、議事のある最後の MTG の 1 件だけを見る。
/// `rows`: (取引, MTG の日, 次回予定の原文)
pub(crate) fn plan_from_minutes(
    plans: &mut Plans,
    rows: &[(String, NaiveDate, String)],
    scope: &HashSet<String>,
    today: NaiveDate,
) {
    let mut last: HashMap<&str, (NaiveDate, &str)> = HashMap::new();
    for (deal, day, next) in rows {
        if !scope.contains(deal) || next.trim().is_empty() || *day > today {
            continue;
        }
        let e = last.entry(deal.as_str()).or_insert((*day, next.as_str()));
        if *day > e.0 {
            *e = (*day, next.as_str());
        }
    }
    for (deal, (day, next)) in last {
        let Some(r) = read_meeting_date(next, day) else {
            continue;
        };
        if r.date < today {
            continue;
        }
        let mut how = format!(
            "{} の MTG の議事の「次回の予定」を、その日を基準に読みました",
            md(day)
        );
        if !r.sure {
            how.push_str("（書いてある曜日と日付が合いません。確かめてください）");
        }
        add_plan(
            plans,
            deal,
            r.date,
            r.time,
            MeetingSource {
                kind: SourceKind::Minutes,
                detail: format!("議事の「次回の予定」: {}", next.trim()),
                how,
            },
        );
    }
}

/// メールからの推定（`CS_MTG実施日_メール由来` の「予定」）。`rows`: (取引, 日, 確かさ)
pub(crate) fn plan_from_mail(
    plans: &mut Plans,
    rows: &[(String, NaiveDate, String)],
    scope: &HashSet<String>,
    today: NaiveDate,
) {
    for (deal, day, certainty) in rows {
        if !scope.contains(deal) || *day < today {
            continue;
        }
        add_plan(
            plans,
            deal,
            *day,
            None,
            MeetingSource {
                kind: SourceKind::Mail,
                detail: "メールからの推定（MTG の案内・日程のやり取りのメール）".into(),
                how: if certainty.is_empty() {
                    "推定".into()
                } else {
                    format!("推定（確かさ: {certainty}）")
                },
            },
        );
    }
}

/// 予定の数え上げと、見る日数の中の予定。(数, 見る日数の中にある取引 → 予定, 予定が分からない, 先だけ)
pub(crate) fn split_plans(
    plans: &Plans,
    deals: &[DealIn],
    today: NaiveDate,
    to: NaiveDate,
) -> (
    ReminderCounts,
    BTreeMap<String, Vec<Upcoming>>,
    Vec<DealRef>,
    Vec<DealRef>,
) {
    let mut counts = ReminderCounts {
        deals: deals.len(),
        ..Default::default()
    };
    let mut near = BTreeMap::new();
    let mut unknown = Vec::new();
    let mut later = Vec::new();
    for d in deals {
        let r = |next: Option<NaiveDate>| DealRef {
            deal_id: d.id.clone(),
            deal_name: d.name.clone(),
            company: d.company.clone(),
            owner_name: d.owner_name.clone(),
            page_url: page_url(&d.id),
            action_date: d.action_date.map(|x| x.to_string()),
            next_mtg: next.map(|x| x.to_string()),
        };
        let Some(p) = plans.get(&d.id).filter(|p| p.keys().any(|k| *k >= today)) else {
            counts.unknown += 1;
            if d.action_date.is_some_and(|a| a >= today && a <= to) {
                counts.unknown_with_action += 1;
            }
            unknown.push(r(None));
            continue;
        };
        let inside: Vec<Upcoming> = p
            .range(today..=to)
            .map(|(day, (time, src))| Upcoming {
                date: day.to_string(),
                time: time.map(hhmm),
                sources: src.clone(),
            })
            .collect();
        if inside.is_empty() {
            counts.later_only += 1;
            later.push(r(p.keys().find(|k| **k > to).copied()));
            continue;
        }
        counts.with_meeting += 1;
        let kinds: BTreeSet<SourceKind> = inside
            .iter()
            .flat_map(|u| u.sources.iter().map(|s| s.kind))
            .collect();
        counts.from_zoom += usize::from(kinds.contains(&SourceKind::Zoom));
        counts.from_minutes += usize::from(kinds.contains(&SourceKind::Minutes));
        counts.from_mail += usize::from(kinds.contains(&SourceKind::Mail));
        near.insert(d.id.clone(), inside);
    }
    unknown.sort_by(|a, b| a.company.cmp(&b.company).then(a.deal_id.cmp(&b.deal_id)));
    later.sort_by(|a, b| a.next_mtg.cmp(&b.next_mtg).then(a.deal_id.cmp(&b.deal_id)));
    (counts, near, unknown, later)
}

// ───────── 読み込み（HubSpot・シート・Zoom。読むだけ） ─────────

/// Zoom の予定の取り出し。担当ごとに 10 分覚える（同じプロセスの中だけ）。
static ZOOM_CACHE: LazyLock<
    tokio::sync::Mutex<HashMap<String, (Instant, Result<Vec<ZoomPlan>, String>)>>,
> = LazyLock::new(Default::default);
const ZOOM_TTL: Duration = Duration::from_secs(10 * 60);

/// Zoom の「これからの会議」の 1 ページから、日時のある会議を取り出す（日時の無い定期の会議は数えない）。
pub(crate) fn zoom_plans_from(
    v: &Value,
    host_name: &str,
    host_owner_id: &str,
    now: DateTime<Utc>,
) -> Vec<ZoomPlan> {
    let horizon = now + chrono::Duration::days(ZOOM_HORIZON_DAYS as i64);
    let mut out = Vec::new();
    for m in v["meetings"].as_array().into_iter().flatten() {
        let Some(start) = m["start_time"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc))
        else {
            continue;
        };
        // 今日の会議は、始まった後も残す（MTG の当日に、その取引を「予定が分からない」にしないため）。
        if jst(start).0 < jst(now).0 || start > horizon {
            continue;
        }
        out.push(ZoomPlan {
            meeting_id: m["id"]
                .as_u64()
                .map(|x| x.to_string())
                .or_else(|| m["id"].as_str().map(str::to_owned))
                .unwrap_or_default(),
            topic: m["topic"].as_str().unwrap_or("").to_string(),
            start,
            host_name: host_name.to_string(),
            host_owner_id: host_owner_id.to_string(),
        });
    }
    out
}

/// 担当 1 人の Zoom の「これからの会議」（`GET /users/{メール}/meetings?type=upcoming`）。
/// 日時の無い定期の会議（type 3）は数えない。見る先は `ZOOM_HORIZON_DAYS` 日まで。
async fn zoom_upcoming_of(
    zoom: &crate::crm::talk_review::zoom::ZoomClient,
    email: &str,
    host_name: &str,
    host_owner_id: &str,
    now: DateTime<Utc>,
) -> Result<Vec<ZoomPlan>, String> {
    let mut out = Vec::new();
    let mut token = String::new();
    for _ in 0..10 {
        let mut path = format!(
            "/users/{}/meetings?type=upcoming&page_size=300",
            urlencoding::encode(email)
        );
        if !token.is_empty() {
            path.push_str(&format!("&next_page_token={}", urlencoding::encode(&token)));
        }
        let (status, v) = zoom
            .get_v2(&path)
            .await
            .map_err(|_| "Zoom に一時的につながりませんでした".to_string())?;
        match status {
            200 => {}
            404 => return Ok(vec![]), // Zoom を使っていない人
            _ => return Err(format!("Zoom が {status} を返しました")),
        }
        out.extend(zoom_plans_from(&v, host_name, host_owner_id, now));
        token = v["next_page_token"].as_str().unwrap_or("").to_string();
        if token.is_empty() {
            break;
        }
    }
    Ok(out)
}

/// 担当たちの Zoom の予定。読めなかった担当の名前も返す。Zoom の設定が無ければ Err。
async fn zoom_plans(
    hosts: &[(String, String, String)],
) -> Result<(Vec<ZoomPlan>, Vec<String>), ()> {
    let Some(zoom) = crate::crm::talk_review::zoom::ZoomClient::from_env() else {
        return Err(());
    };
    let now = Utc::now();
    let mut out = Vec::new();
    let mut failed = Vec::new();
    let mut need = Vec::new();
    {
        let cache = ZOOM_CACHE.lock().await;
        for h in hosts {
            match cache.get(&h.0) {
                Some((at, r)) if at.elapsed() < ZOOM_TTL => match r {
                    Ok(v) => out.extend(v.iter().filter(|z| jst(z.start).0 >= jst(now).0).cloned()),
                    Err(_) => failed.push(h.1.clone()),
                },
                _ => need.push(h.clone()),
            }
        }
    }
    use futures::StreamExt;
    let fetched: Vec<_> = futures::stream::iter(need.into_iter().map(|h| {
        let zoom = zoom.clone();
        async move {
            let r = zoom_upcoming_of(&zoom, &h.0, &h.1, &h.2, now).await;
            (h, r)
        }
    }))
    .buffer_unordered(4)
    .collect()
    .await;
    let mut cache = ZOOM_CACHE.lock().await;
    for (h, mut r) in fetched {
        // 読み直した一覧に無くても、前に覚えた今日の始まった会議は残す
        // （Zoom の「これからの会議」は、終わった会議を返さないことがあるため）。
        if let (Ok(new), Some((_, Ok(old)))) = (&mut r, cache.get(&h.0)) {
            let keep = keep_started_today(old, new, now);
            new.extend(keep);
        }
        match &r {
            Ok(v) => out.extend(v.iter().cloned()),
            Err(_) => failed.push(h.1.clone()),
        }
        // 失敗は 1 分だけ覚える（すぐ読み直せるように）。
        let at = if r.is_ok() {
            Instant::now()
        } else {
            Instant::now()
                .checked_sub(ZOOM_TTL - Duration::from_secs(60))
                .unwrap_or_else(Instant::now)
        };
        cache.insert(h.0, (at, r));
    }
    out.sort_by(|a, b| a.start.cmp(&b.start).then(a.meeting_id.cmp(&b.meeting_id)));
    failed.sort();
    failed.dedup();
    Ok((out, failed))
}

/// 前に覚えた会議のうち、今日（日本時間）始まっていて、読み直した一覧に無いもの。
pub(crate) fn keep_started_today(
    old: &[ZoomPlan],
    new: &[ZoomPlan],
    now: DateTime<Utc>,
) -> Vec<ZoomPlan> {
    old.iter()
        .filter(|z| jst(z.start).0 == jst(now).0 && z.start <= now)
        .filter(|z| {
            !new.iter()
                .any(|n| n.meeting_id == z.meeting_id && n.start == z.start)
        })
        .cloned()
        .collect()
}

/// 担当の選び方（`me` / `all` / ID。ID は `,` で区切って複数）。全員なら None。
fn owner_choice(
    query: &ReminderQuery,
    owners: &[owner_todo::Owner],
    email: &str,
) -> Result<Option<Vec<owner_todo::Owner>>, String> {
    match query.owner.as_deref().unwrap_or("me") {
        "all" => Ok(None),
        "me" => owners
            .iter()
            .find(|o| o.is_email(email))
            .map(|o| Some(vec![o.clone()]))
            .ok_or_else(|| {
                "ログインした方が HubSpot の担当者に見つかりません。担当を選んでください".into()
            }),
        ids => {
            let found: Vec<_> = owners
                .iter()
                .filter(|o| ids.split(',').any(|id| id == o.id))
                .cloned()
                .collect();
            (!found.is_empty())
                .then_some(Some(found))
                .ok_or_else(|| "その担当は見つかりません".into())
        }
    }
}

/// 稼働中の取引か（納品管理・紹介料とオプション契約を除く・終わったステージでない）。
pub(crate) fn active_deal(pipeline: Option<&str>, name: &str, stage: &str) -> bool {
    listings::is_delivery(pipeline)
        && !cs::is_excluded_deal(name, stage)
        && !owner_todo::ENDED_STAGES.contains(&stage)
}
fn active(deal: &owner_todo::WorkDeal) -> bool {
    active_deal(
        deal.record.value("pipeline"),
        deal.record.value("dealname").unwrap_or(""),
        deal.record.value("dealstage").unwrap_or(""),
    )
}

/// 組み立てに使う、読み終えた材料（HubSpot・シート・Zoom）。手元の確かめでも同じ組み立てを通す。
pub(crate) struct Loaded {
    pub(crate) today: NaiveDate,
    pub(crate) days: u32,
    /// 見ている担当の名前（全員なら「全員」）と ID（全員なら `all`）。
    pub(crate) owner_label: String,
    pub(crate) owner: String,
    /// 社内の人の名前（コンサル担当）。MTG のホストの名前もあとで足す。
    pub(crate) staff: Vec<String>,
    /// 見ている担当の、稼働中の取引。
    pub(crate) deals: Vec<DealIn>,
    /// 結び付けに使う、納品管理の全取引。
    pub(crate) all_deals: Vec<LDeal>,
    pub(crate) sheets: cs::Sheets,
    pub(crate) summary: Option<Arc<crate::handlers::call_quality::sheets::SheetData>>,
    /// Zoom の予定と、読めなかった担当。Zoom の設定が無ければ None。
    pub(crate) zoom: Option<(Vec<ZoomPlan>, Vec<String>)>,
    /// 取引 → 直近 7 日に変わった求人 (日, 求人名, 項目)。集計が無ければ None。
    pub(crate) listing: Option<ListingChanges>,
    pub(crate) notes: Vec<String>,
}

/// 材料から答えを組み立てる（読み込みはしない。重いので `spawn_blocking` で呼ぶ）。
pub(crate) fn assemble(l: Loaded) -> ReminderAnswer {
    let to = l.today + Days::new(u64::from(l.days));
    let mut answer = ReminderAnswer {
        today: l.today.to_string(),
        to: to.to_string(),
        days: l.days,
        owner_label: l.owner_label,
        owner: l.owner,
        notes: l.notes,
        data_day: cs::data_as_of(&l.sheets.meta).and_then(|s| cs::date10(&s)),
        ..Default::default()
    };
    let mut gaps = Vec::new();
    let mut gap = |what: String, plans: bool| gaps.push(Gap { what, plans });
    if l.summary.is_none() {
        gap("電話の要約".into(), false);
        answer
            .notes
            .push("電話の要約のシートを読めませんでした。電話から拾ったものは出ていません".into());
    }
    let scope: HashSet<String> = l.deals.iter().map(|d| d.id.clone()).collect();
    let mut plans: Plans = BTreeMap::new();
    let mtg = &l.sheets.mtg;
    let internal = internal_of(&l.staff, &l.sheets);
    let minutes_rows: Vec<(String, NaiveDate, String)> = mtg
        .rows
        .iter()
        .filter_map(|r| {
            Some((
                mtg.get(r, "deal_id").trim().to_string(),
                cs::date10(mtg.get(r, "開催日"))?,
                mtg.get(r, "次回予定").to_string(),
            ))
        })
        .collect();
    plan_from_minutes(&mut plans, &minutes_rows, &scope, l.today);
    let mm = &l.sheets.mail_mtg;
    let mail_rows: Vec<(String, NaiveDate, String)> = mm
        .rows
        .iter()
        .filter(|r| mm.get(r, "kind").trim() == "予定")
        .filter_map(|r| {
            Some((
                mm.get(r, "deal_id").trim().to_string(),
                cs::date10(mm.get(r, "date"))?,
                mm.get(r, "certainty").trim().to_string(),
            ))
        })
        .collect();
    plan_from_mail(&mut plans, &mail_rows, &scope, l.today);
    match &l.zoom {
        None => {
            gap("Zoom の予定".into(), true);
            answer
                .notes
                .push("Zoom の設定が無いので、Zoom の予定は見ていません".into());
        }
        Some((zoom, failed)) => {
            if !failed.is_empty() {
                gap(format!("Zoom の予定（{}）", failed.join("・")), true);
                answer.notes.push(format!(
                    "Zoom の予定を読めなかった担当がいます（{}）。その人の予定は Zoom からは出ていません",
                    failed.join("・")
                ));
            }
            let resolver = resolver_from(l.all_deals, &l.sheets);
            let (unlinked, interviews) = link_zoom(&mut plans, zoom, &resolver, &scope);
            if interviews > 0 {
                answer.notes.push(format!(
                    "Zoom の予定のうち、面接・面談の予定 {interviews} 件は出していません（件名に応募者の名前が入るため）"
                ));
            }
            answer.unlinked_zoom = unlinked
                .into_iter()
                .filter_map(|(z, reason)| {
                    let (day, time) = jst(z.start);
                    (day >= l.today && day <= to).then(|| UnlinkedZoom {
                        date: day.to_string(),
                        time: Some(hhmm(time)),
                        topic: mask_names(&z.topic, &internal),
                        host_name: z.host_name,
                        reason,
                    })
                })
                .collect();
        }
    }
    // 予定の説明（Zoom の件名・議事の原文）にも応募者の名前が入ることがあるので伏せる。
    for src in plans
        .values_mut()
        .flat_map(|p| p.values_mut())
        .flat_map(|(_, v)| v.iter_mut())
    {
        src.detail = mask_names(&src.detail, &internal);
    }
    let (counts, near, unknown, later) = split_plans(&plans, &l.deals, l.today, to);
    answer.counts = counts;
    answer.unknown_deals = unknown;
    answer.later_deals = later;
    // Zoom の開催記録のシートは読めなくても画面を出す（コンサルKPI と同じ）。そのときは MTG の日が欠けることを書く。
    match l.sheets.zoom_status() {
        "missing" => answer.notes.push(
            "Zoom の開催記録を読めていません。開いた MTG の日は、録画の議事とメールからの推定だけで数えています".into(),
        ),
        "stale" => answer.notes.push(
            "Zoom の開催記録は今回読めなかったので、前に読めた分を使っています".into(),
        ),
        _ => {}
    }
    if l.sheets.zoom_status() != "ready" {
        gap("Zoom の開催記録".into(), false);
    }
    if l.listing.is_none() {
        gap("求人の変更の記録".into(), false);
        answer.notes.push(
            "求人の変更の記録（直近 7 日）をまだ読めていません。求人の約束は「確かめてください」のままです".into(),
        );
    }
    let summaries_known = l.summary.is_some();
    let mut cards: Vec<DealCard> = l
        .deals
        .iter()
        .filter(|d| near.contains_key(&d.id))
        .map(|d| {
            let mut c = card_of(
                d,
                near.get(&d.id).cloned().unwrap_or_default(),
                &l.sheets,
                l.summary.as_deref(),
                l.listing.as_ref(),
                &internal,
                l.today,
            );
            // 要約のシートを読めなかったときは、どの電話にも要約が無く見えるので出さない。
            if !summaries_known {
                c.unsummarized_calls.clear();
                c.unsummarized_count = 0;
            }
            c
        })
        .collect();
    cards.sort_by(|a, b| {
        let first = |c: &DealCard| c.upcoming.first().map(|u| (u.date.clone(), u.time.clone()));
        first(a).cmp(&first(b)).then(a.deal_id.cmp(&b.deal_id))
    });
    answer.cards = cards;
    answer.gaps = gaps;
    answer
}

/// 「記録あり」の手がかりの文に入れたメールの件名（`…に送ったメールがあります（種類「件名」）`）。
static EVIDENCE_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"に送ったメールがあります（([^「（）]*)「.*」）$").expect("regex")
});

/// メールの件名を外す。件名は、その案件の担当と管理者だけに出す（ADR-046。応募者あてのメールの件名に
/// 応募者の名前が入ることがあり、印で見分けられないので全部外す。コンサルKPI の案件の詳細の `gate_subjects` と同じ）。
/// 件名の一覧と、「記録あり」の手がかりに入れた件名の両方から外す。
pub(crate) fn hide_mail_subjects(card: &mut DealCard) {
    for m in &mut card.mails {
        m.subject.clear();
        m.subject_hidden = true;
    }
    for it in &mut card.items {
        if let Some(e) = it.evidence.as_mut() {
            if EVIDENCE_SUBJECT.is_match(e) {
                *e = EVIDENCE_SUBJECT
                    .replace(
                        e,
                        "に送ったメールがあります（$1。件名は担当と管理者だけに出します）",
                    )
                    .into_owned();
            }
        }
    }
}

/// 電話の要約の「次にやること」を、約束 1 件ずつの文に分ける（4 文字に満たない切れ端は数えない）。
/// 「今日の MTG」の約束と、案件の詳細で隠したときの件数（D275）が同じ数え方を使う。
pub(crate) fn call_next_sentences(next: &str) -> impl Iterator<Item = &str> {
    next.split(['。', '\n'])
        .map(str::trim)
        .filter(|x| x.chars().count() >= 4)
}

/// 約束の番号。「やること」の「議事の約束」の行と同じ（D159）。
pub(crate) fn key_of(card: &DealCard, item: &Item) -> String {
    crate::flow::external::promise_key(&card.deal_id, &item.said_on, &item.mark)
}

/// 「やること」で「済み」にした約束に、印を付ける。「やること」に出るのは弊社の分だけなので、弊社の分だけを見る。
pub(crate) fn mark_done(cards: &mut [DealCard], is_done: impl Fn(&str) -> bool) {
    for card in cards {
        for i in 0..card.items.len() {
            let item = &card.items[i];
            if item.who == Who::Ours && !item.event && is_done(&key_of(card, item)) {
                card.items[i].state = ItemState::Done;
                card.items[i].overdue = false;
            }
        }
    }
}

/// 決まったこと（議事の約束の文・発言の引用・電話の要約の「次にやること」と、その根拠）を外し、件数だけを残す。
/// 中身は、その案件の担当と管理者だけに返す（D146。「やること」の約束の行と同じ形）。
/// 予定の出どころに入れた、議事の「次回の予定」の原文も外す（自由に書かれた議事の一部で、用件や人が入りうる）。
pub(crate) fn hide_promises(card: &mut DealCard) {
    let n = (card.items.iter())
        .filter(|i| !i.event && i.state != ItemState::Done)
        .count();
    card.items.clear();
    card.hidden_items = Some(n);
    for source in card.upcoming.iter_mut().flat_map(|u| &mut u.sources) {
        if source.kind == SourceKind::Minutes {
            source.detail = "議事から".into();
        }
    }
}

/// 議事の約束・電話の「次にやること」・予定だけの文・メールが 1 つずつのカード（人・取引は作り物）。
#[cfg(test)]
pub(crate) fn sample_card(id: &str) -> DealCard {
    let item = |from, text: &str, event| Item {
        from,
        said_on: "2026-12-10".into(),
        text: text.into(),
        who: Who::Ours,
        who_raw: String::new(),
        due: None,
        due_raw: String::new(),
        due_next_mtg: false,
        overdue: false,
        state: ItemState::Check,
        evidence: None,
        quote: (from == ItemFrom::Minutes).then(|| "架空の発言".into()),
        basis: (from == ItemFrom::Call).then(|| "架空の要約".into()),
        link: None,
        link_label: String::new(),
        stale: None,
        limit: None,
        event,
        old: false,
        mark: String::new(),
    };
    DealCard {
        deal_id: id.into(),
        deal_name: String::new(),
        company: String::new(),
        owner_name: String::new(),
        hubspot_url: String::new(),
        page_url: String::new(),
        upcoming: vec![Upcoming {
            date: "2026-12-25".into(),
            time: None,
            sources: [
                (SourceKind::Zoom, "Zoom の予定「架空の会議」"),
                (
                    SourceKind::Minutes,
                    "議事の「次回の予定」: 架空の用件で25日",
                ),
            ]
            .map(|(kind, detail)| MeetingSource {
                kind,
                detail: detail.into(),
                how: "架空の当て方".into(),
            })
            .into(),
        }],
        last_mtg: None,
        minutes_date: Some("2026-12-10".into()),
        minutes_note: String::new(),
        items: vec![
            item(ItemFrom::Minutes, "架空の約束", false),
            item(ItemFrom::Call, "架空の次の一手", false),
            item(ItemFrom::Minutes, "25日10時に打ち合わせ", true),
        ],
        hidden_items: None,
        mails: vec![MailRef {
            date: "2026-12-11".into(),
            direction: "sent".into(),
            kind: "MTG実施".into(),
            subject: "架空の件名".into(),
            subject_hidden: false,
            link: None,
        }],
        applicant_mails: 0,
        unsummarized_calls: vec![],
        unsummarized_count: 0,
        indeed: None,
    }
}

/// 取引 → 次の MTG の日（稼働中の全取引。画面と同じ予定の取り方・当て方）と、予定を読めなかった所。
/// 流れの見張り役が営業日の朝に呼ぶ。シートは手元の値だけを使う（取り直しは [`refresh_promise_sources`]）。
pub(crate) async fn next_dates(
    service: &JobReadService,
) -> Result<(BTreeMap<String, NaiveDate>, Vec<String>), ToolError> {
    let query = ReminderQuery {
        owner: Some("all".into()),
        days: Some(MAX_DAYS),
    };
    let answer = answer(service, &query, "", true).await?;
    let mut dates = BTreeMap::new();
    let near = answer
        .cards
        .iter()
        .filter_map(|c| Some((&c.deal_id, &c.upcoming.first()?.date)));
    let later = answer
        .later_deals
        .iter()
        .filter_map(|d| Some((&d.deal_id, d.next_mtg.as_ref()?)));
    for (id, day) in near.chain(later) {
        if let Some(day) = cs::date10(day) {
            dates.insert(id.clone(), day);
        }
    }
    let gaps = answer.gaps.into_iter().filter(|g| g.plans);
    Ok((dates, gaps.map(|g| g.what).collect()))
}

pub(crate) async fn run(
    service: &JobReadService,
    query: &ReminderQuery,
    email: &str,
) -> Result<ReminderAnswer, ToolError> {
    answer(service, query, email, false).await
}

/// `held` なら、シートは手元の値だけを使う（人が見ている印を付けず、読みに行かない）。
async fn answer(
    service: &JobReadService,
    query: &ReminderQuery,
    email: &str,
    held: bool,
) -> Result<ReminderAnswer, ToolError> {
    let today = today();
    let days = query.days.unwrap_or(DEFAULT_DAYS).clamp(1, MAX_DAYS);
    let view = owner_todo::view(service).await;
    let Some(snapshot) = view.snapshot.filter(|s| s.complete) else {
        return Err(ToolError::Preparing);
    };
    let owners = owner_todo::owners(service).await?;
    // 担当の候補: 稼働中の取引のコンサル担当。
    let assigned: BTreeSet<&str> = snapshot
        .deals
        .values()
        .filter(|d| active(d))
        .filter_map(|d| d.assignment.consultant.as_deref())
        .collect();
    let choices: Vec<AskChoice> = owners
        .iter()
        .filter(|o| assigned.contains(o.id.as_str()))
        .map(|o| AskChoice {
            id: o.id.clone(),
            label: o.name.clone(),
            note: String::new(),
        })
        .collect();
    let owner = match owner_choice(query, &owners, email) {
        Ok(o) => o,
        Err(msg) => {
            return Ok(ReminderAnswer {
                status: ReminderStatus::Cannot,
                today: today.to_string(),
                days,
                owners: choices,
                notes: vec![msg],
                ..Default::default()
            })
        }
    };
    let name_of = |id: &str| {
        owners
            .iter()
            .find(|o| o.id == id)
            .map(|o| o.name.clone())
            .unwrap_or_else(|| "（担当なし）".into())
    };
    let deals: Vec<DealIn> = snapshot
        .deals
        .iter()
        .filter(|(_, d)| active(d))
        .filter(|(_, d)| {
            owner.as_ref().is_none_or(|o| {
                o.iter()
                    .any(|o| d.assignment.consultant.as_deref() == Some(o.id.as_str()))
            })
        })
        .map(|(id, d)| {
            let consultant = d.assignment.consultant.clone().unwrap_or_default();
            let name = d.record.value("dealname").unwrap_or("").to_string();
            DealIn {
                id: id.clone(),
                company: snapshot
                    .companies
                    .get(id)
                    .and_then(|c| c.1.clone())
                    .unwrap_or_else(|| name.clone()),
                name,
                owner_name: name_of(&consultant),
                owner_id: consultant,
                action_date: d
                    .assignment
                    .actionyotei
                    .as_deref()
                    .and_then(owner_todo::date),
            }
        })
        .collect();
    let all_deals: Vec<LDeal> = snapshot
        .deals
        .iter()
        .filter(|(_, d)| listings::is_delivery(d.record.value("pipeline")))
        .map(|(id, d)| {
            let v = |k| d.record.value(k).unwrap_or("").to_string();
            LDeal::new(
                id.clone(),
                v("dealname"),
                v("contract_start_date"),
                v("contract_expiration_date"),
                d.assignment.consultant.clone().unwrap_or_default(),
            )
        })
        .collect();

    // ---- シート（コンサルKPI と同じもの） ----
    let cq = crate::handlers::call_quality::routes::cq_state()
        .map_err(|_| ToolError::Cannot("コンサルKPI のシートが設定されていません".into()))?;
    let (sheets, summary) = if held {
        let sheets = cs::held(&cq.store).await.ok_or_else(|| {
            ToolError::Cannot("コンサルKPI のシートがまだ手元にありません".into())
        })?;
        (sheets, cs::held_call_summary(&cq.store).await)
    } else {
        cs::note_view(Some(cs::VIEW_WAIT)).await;
        let sheets = cs::load(&cq.client, &cq.store)
            .await
            .map_err(|_| ToolError::Cannot("コンサルKPI のシートを読めませんでした".into()))?;
        let summary = cs::load_call_summary(&cq.client, &cq.store, false).await;
        (sheets, summary)
    };

    // ---- Zoom の予定（見ている取引の担当の分だけ） ----
    let mut hosts: Vec<(String, String, String)> = deals
        .iter()
        .filter_map(|d| owners.iter().find(|o| o.id == d.owner_id))
        .filter(|o| !o.email().is_empty())
        .map(|o| (o.email().to_string(), o.name.clone(), o.id.clone()))
        .collect();
    hosts.sort();
    hosts.dedup();
    let zoom = zoom_plans(&hosts).await.ok();

    // ---- 求人の変更（直近 7 日の集計。読み直しは始めない） ----
    let listing = listing_changes(service).await;
    let mut notes = Vec::new();
    if view.refreshing {
        notes.push("取引の一覧を読み直しています。少し古いことがあります".into());
    }
    let loaded = Loaded {
        today,
        days,
        owner_label: owner.as_ref().map_or("全員".into(), |o| {
            o.iter()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>()
                .join("・")
        }),
        owner: owner.as_ref().map_or("all".into(), |o| {
            o.iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>()
                .join(",")
        }),
        // 社員の名前は、コンサル担当（稼働中の取引の担当）だけ。営業・BPO まで入れると、顧客の人と同じ姓が増える。
        staff: owners
            .iter()
            .filter(|o| assigned.contains(o.id.as_str()))
            .map(|o| o.name.clone())
            .collect(),
        deals,
        all_deals,
        sheets,
        summary,
        zoom,
        listing,
        notes,
    };
    let mut answer = tokio::task::spawn_blocking(move || assemble(loaded))
        .await
        .map_err(|_| ToolError::Cannot("取引の記録を組み立てられませんでした".into()))?;
    answer.owners = choices;
    let flow = crate::flow::worker::FlowState::global();
    mark_done(&mut answer.cards, |key| flow.is_done(key));
    if flow.enabled && !flow.marks_ready() {
        answer.gaps.push(Gap {
            what: "「やること」で済みにした印".into(),
            plans: false,
        });
        answer.notes.push(
            "「やること」で済みにした印をまだ読めていません。済みにした約束が残って見えることがあります".into(),
        );
    }
    attach_indeed(service, &snapshot, &mut answer.cards).await;
    Ok(answer)
}

/// D151: 人が入れた Indeed の一覧の要約をカードに添える (下調べと同じ記録。スイッチが止まっていれば読まない)。
/// 読めなければ添えない (カードは今までどおり)。
async fn attach_indeed(
    service: &JobReadService,
    snapshot: &owner_todo::Snapshot,
    cards: &mut [DealCard],
) {
    if crate::flow::indeed::SWITCH.mode() != crate::flow::drafts::switch::FlowSwitchMode::Button {
        return;
    }
    let Some(audit) = service.audit.as_ref() else {
        return;
    };
    let deals: Vec<(String, Vec<String>)> = cards
        .iter()
        .map(|card| {
            let companies = snapshot
                .companies
                .get(&card.deal_id)
                .map(|c| c.0.clone())
                .filter(|c| !c.is_empty())
                .into_iter()
                .collect();
            (card.deal_id.clone(), companies)
        })
        .collect();
    let Ok(mut found) = crate::flow::indeed::for_deals(audit, &deals).await else {
        tracing::warn!("mtg reminder: Indeed の一覧を読めませんでした (カードには添えません)");
        return;
    };
    for card in cards.iter_mut() {
        card.indeed = found
            .remove(&card.deal_id)
            .and_then(|sets| crate::flow::indeed::summary(&sets));
    }
}

/// 夜の更新と同じ結び付けの道具。取引は納品管理の全取引、案内メールの会議番号は `CS_メール履歴`、
/// 過去の同じ会議番号は `CS_MTG実施日_Zoom由来`（契約期間の中の開催）。
pub(crate) fn resolver_from(deals: Vec<LDeal>, sheets: &cs::Sheets) -> Resolver {
    let mh = &sheets.mail_history;
    let mut mail: HashMap<String, BTreeSet<String>> = HashMap::new();
    for r in &mh.rows {
        let mid = crate::consulting_sync::mtg::link::meeting_id(mh.get(r, "zoom_meeting_id"));
        let did = mh.get(r, "deal_id").trim();
        if !mid.is_empty() && !did.is_empty() {
            mail.entry(mid).or_default().insert(did.to_string());
        }
    }
    let mut resolver = Resolver::new(deals, mail);
    let z = &sheets.zoom_mtg;
    for r in &z.rows {
        let did = z.get(r, "deal_id").trim();
        let mid = z.get(r, "zoom_meeting_id").trim();
        if did.is_empty() || mid.is_empty() || !cs::zoom_in_contract(z, r) {
            continue;
        }
        resolver.push_history(mid, "", z.get(r, "start_jst"), z.get(r, "uuid"), did);
    }
    resolver
}

#[cfg(test)]
#[path = "mtg_reminder_tests.rs"]
mod tests;
