//! 3 種類の判定 (`in_stage` / `date_offset` / `calendar`)。純粋関数 (HubSpot も時計も読まない)。
//!
//! 読み取り側が決まりごとに集めた記録 ([`FlowRecord`]) と、今日・休み・担当の対応 ([`DetectCtx`]) を渡すと、
//! 今出す「やること」と、範囲の外で出さなかった件数を返す。状態が進んだ記録は条件に合わないので、
//! 返す一覧に入らない (= 消える)。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Weekday};
use sha2::{Digest, Sha256};

use super::rules::{
    parse_weekday, unit_of_lead, Aggregate, Assignee, CalendarSpec, Condition, DateSource,
    MonthWindow, ObjectKind, ResolvedRule, RuleKind, CONTRACT_TYPE, PROVISIONAL_UNIT, UNIT_LEAD,
};
use super::{AssigneeSource, FlowObjectType, FlowTask};

/// 日本時間
pub fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST")
}

// ---------------------------------------------------------------------------
// 営業日
// ---------------------------------------------------------------------------

/// 営業日の暦 (土日 + 設定の休み)。休みの表はこの 1 つだけで、「やること」・朝の知らせ・トークの途中経過が
/// 同じものを使う (D158。[`super::worker::FlowState::calendar`])。空なら土日だけ。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BusinessCalendar {
    pub days: BTreeSet<NaiveDate>,
    /// 毎年の休み (月, 日)
    pub yearly: BTreeSet<(u32, u32)>,
}

impl BusinessCalendar {
    pub fn new(days: BTreeSet<NaiveDate>, yearly: BTreeSet<(u32, u32)>) -> Self {
        Self { days, yearly }
    }

    pub fn is_business_day(&self, d: NaiveDate) -> bool {
        !matches!(d.weekday(), Weekday::Sat | Weekday::Sun)
            && !self.days.contains(&d)
            && !self.yearly.contains(&(d.month(), d.day()))
    }

    /// その日 (休みなら次の営業日)
    pub fn on_or_after(&self, mut d: NaiveDate) -> NaiveDate {
        // 長い休みでも 60 日で止める (設定の誤りで回り続けないため)
        for _ in 0..60 {
            if self.is_business_day(d) {
                return d;
            }
            d += Duration::days(1);
        }
        d
    }

    /// `n` 営業日後 (0 ならその日、休みなら次の営業日)
    pub fn add(&self, d: NaiveDate, n: u32) -> NaiveDate {
        let mut x = self.on_or_after(d);
        for _ in 0..n {
            x = self.on_or_after(x + Duration::days(1));
        }
        x
    }

    /// `n` 営業日前 (前営業日 = 1)
    pub fn sub(&self, d: NaiveDate, n: u32) -> NaiveDate {
        let mut x = d;
        for _ in 0..n {
            x -= Duration::days(1);
            for _ in 0..60 {
                if self.is_business_day(x) {
                    break;
                }
                x -= Duration::days(1);
            }
        }
        x
    }

    /// その日 (休みなら前の営業日)
    pub fn on_or_before(&self, d: NaiveDate) -> NaiveDate {
        self.sub(d + Duration::days(1), 1)
    }

    /// その日が、その週の最初の営業日か (月曜が休みなら、次の営業日)
    pub fn is_first_of_week(&self, d: NaiveDate) -> bool {
        let monday = d - Duration::days(d.weekday().num_days_from_monday() as i64);
        self.on_or_after(monday) == d
    }

    /// `from` より後で `to` までの営業日の数 (`to <= from` なら 0)
    pub fn between(&self, from: NaiveDate, to: NaiveDate) -> u32 {
        if to <= from {
            return 0;
        }
        let mut n = 0;
        let mut d = from + Duration::days(1);
        while d <= to {
            if self.is_business_day(d) {
                n += 1;
            }
            d += Duration::days(1);
        }
        n
    }

    /// その月の第 n 営業日 (月の中に無ければ None)
    pub fn nth_of_month(&self, year: i32, month: u32, n: u32) -> Option<NaiveDate> {
        let mut d = NaiveDate::from_ymd_opt(year, month, 1)?;
        let mut k = 0;
        while d.month() == month {
            if self.is_business_day(d) {
                k += 1;
                if k == n {
                    return Some(d);
                }
            }
            d += Duration::days(1);
        }
        None
    }

    /// その月の最後の営業日の `n` 営業日前
    pub fn before_month_end(&self, y: i32, m: u32, n: u32) -> Option<NaiveDate> {
        let first = NaiveDate::from_ymd_opt(y, m, 1)?;
        Some(self.sub(self.month_end_from(first), n))
    }

    /// [`Self::before_month_end`] の回のうち、`occ` の 1 つ前の回の日。
    /// 決まりと暦だけから計算するので、同じ `occ` ならいつ呼んでも同じ
    pub fn prev_before_month_end(&self, occ: NaiveDate, n: u32) -> Option<NaiveDate> {
        let (mut y, mut m) = (occ.year(), occ.month());
        for _ in 0..3 {
            match self.before_month_end(y, m, n)? {
                d if d < occ => return Some(d),
                _ => (y, m) = prev_month(y, m),
            }
        }
        None
    }

    /// `d` 以降で、その月の最後の営業日 (`d` が月の最後の営業日より後なら次の月の最後の営業日)
    pub fn month_end_from(&self, d: NaiveDate) -> NaiveDate {
        let mut month_start = d.with_day(1).unwrap_or(d);
        for _ in 0..3 {
            let next = add_month(month_start);
            let mut x = next - Duration::days(1);
            while x >= month_start && !self.is_business_day(x) {
                x -= Duration::days(1);
            }
            if x >= d && x >= month_start {
                return x;
            }
            month_start = next;
        }
        d
    }
}

fn add_month(d: NaiveDate) -> NaiveDate {
    let (y, m) = if d.month() == 12 {
        (d.year() + 1, 1)
    } else {
        (d.year(), d.month() + 1)
    };
    NaiveDate::from_ymd_opt(y, m, 1).unwrap_or(d)
}

fn prev_month(y: i32, m: u32) -> (i32, u32) {
    if m == 1 {
        (y - 1, 12)
    } else {
        (y, m - 1)
    }
}

// ---------------------------------------------------------------------------
// 入力
// ---------------------------------------------------------------------------

/// 読み取り側が渡す 1 件 (取引か応募)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowRecord {
    pub id: String,
    /// 取引名 (応募は空のまま。応募者の名前は読まない)
    pub title: String,
    pub pipeline: String,
    pub stage: String,
    /// 項目の値 (HubSpot の文字のまま)
    pub props: BTreeMap<String, String>,
    /// `NoNewerCompanyDeal` の答え。読み取り側が調べられなかったら None (条件は成り立つとみなす)
    pub newer_company_deal: Option<bool>,
    /// 「やること」の key の末尾に足す文字。1 つの取引から行を 2 つ以上出すとき・下書きが読む印に使う
    /// (`:to:ops`・`:doc:<書類の ID>`)。ふつうは空
    pub key_suffix: String,
    /// 同じ会社のほかの取引。読み取り側が調べられなかったら None (それを見る条件は成り立つとみなす)
    pub company_deals: Option<std::sync::Arc<Vec<CompanyDeal>>>,
    /// 集計の決まりで、この 1 件が何件ぶんか (担当ごとの件数を Search の total で数えたとき)。None は 1 件
    pub weight: Option<u32>,
}

/// 同じ会社のほかの取引 1 件
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompanyDeal {
    pub id: String,
    pub pipeline: String,
    pub stage: String,
    pub title: String,
    pub created_ms: i64,
    pub contract_start: Option<NaiveDate>,
    pub contract_end: Option<NaiveDate>,
    pub contract_type: String,
    /// 今のステージに入った日時
    pub stage_entered: Option<DateTime<FixedOffset>>,
}

impl FlowRecord {
    pub(crate) fn prop(&self, name: &str) -> Option<&str> {
        self.props
            .get(name)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    }
}

/// 担当者 (HubSpot の owner)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerInfo {
    pub email: String,
    pub name: String,
    /// HubSpot のチームの名前
    pub teams: Vec<String>,
    /// 退職者でない (HubSpot で archived でない)
    pub active: bool,
}

/// 判定に要る今の状態。
pub struct DetectCtx<'a> {
    pub now: DateTime<FixedOffset>,
    pub cal: &'a BusinessCalendar,
    /// 役割 → メール (オーナーが確かめた対応)
    pub roles: &'a BTreeMap<String, String>,
    /// 役割 → メールの候補 (組織の対応表から作ったもの。確かめた対応が無い役割だけに使う)
    pub role_candidates: &'a BTreeMap<String, String>,
    /// owner ID → 担当者
    pub owners: &'a HashMap<String, OwnerInfo>,
    pub fallback_email: &'a str,
    pub portal_id: &'a str,
    /// 「済み」を押した key。この行は作らない
    pub done: &'a HashSet<String>,
    /// 「済み」を押した key と、押した時刻。日を決め直した行の期限 (D171) と、元の行が済みの取引だけに出す決まり (D170) に使う。
    /// 行は隠さない。周回は「済み」の行も作るので、`done` は空で、こちらだけを渡す
    pub marked: &'a HashMap<String, DateTime<FixedOffset>>,
    /// 決まりに `lookback_days` が無いときの範囲
    pub default_lookback_days: u32,
    /// 動かし始める日。これより前に始まっていた「やること」は `carried_over` にする
    pub go_live: Option<NaiveDate>,
}

impl DetectCtx<'_> {
    pub fn today(&self) -> NaiveDate {
        self.now.with_timezone(&jst()).date_naive()
    }
}

/// 決まり 1 つの結果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuleOutput {
    pub tasks: Vec<FlowTask>,
    /// 始まりが範囲 (`lookback_days`) より前で出さなかった件数
    pub out_of_range: usize,
    /// 始まりの日時が読めなかった件数
    pub missing_start: usize,
    /// 次の契約があるかを確かめられず、出さなかった件数 (`no_next_contract`)
    pub unverified: usize,
    /// 「済み」にしたのに動いていないので、もう一度出す行 (key, その「済み」を押した時刻)
    pub redo: Vec<(String, DateTime<FixedOffset>)>,
}

// ---------------------------------------------------------------------------
// 日時の読み方
// ---------------------------------------------------------------------------

/// HubSpot の日付・日時 (`YYYY-MM-DD`・ISO 8601・UNIX ミリ秒) を JST の日時に
pub fn parse_hubspot_time(s: &str) -> Option<DateTime<FixedOffset>> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(ms) = s.parse::<i64>() {
        return jst().timestamp_millis_opt(ms).single();
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return jst().from_local_datetime(&d.and_hms_opt(0, 0, 0)?).single();
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&jst()))
}

pub(super) fn midnight(d: NaiveDate) -> DateTime<FixedOffset> {
    jst()
        .from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("0 時"))
        .single()
        .expect("JST は一意")
}

fn iso(d: DateTime<FixedOffset>) -> String {
    d.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// 取り込み名 (末尾の「 (31-40)」のような分割の印は外す。`crm::list_segments` と同じ決まり)
pub fn import_name(source: Option<&str>, detail: Option<&str>) -> String {
    if source != Some("IMPORT") {
        return String::new();
    }
    let t = detail.unwrap_or("").trim();
    match t.rfind(" (") {
        Some(i)
            if t.ends_with(')')
                && t[i + 2..t.len() - 1]
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-') =>
        {
            t[..i].trim().to_string()
        }
        _ => t.to_string(),
    }
}

fn short_hash(s: &str) -> String {
    let h = Sha256::digest(s.as_bytes());
    h.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// 判定
// ---------------------------------------------------------------------------

/// 案件管理で扱う納品管理のパイプライン (`job_copy_live::listing_pipelines` と同じ)
pub(super) const DELIVERY_PIPELINES: [&str; 2] = ["21596025", "743961896"];

/// 1 件の記録が決まりの「今いる所」に合うか (ステージ・パイプライン・時刻によらない条件)
fn in_scope(rule: &ResolvedRule, r: &FlowRecord, owners: &HashMap<String, OwnerInfo>) -> bool {
    let here = (r.pipeline.clone(), r.stage.clone());
    if !rule.stages.is_empty() && !rule.stages.contains(&here) {
        return false;
    }
    if rule.not_stages.contains(&here) {
        return false;
    }
    if !rule.rule.pipelines.is_empty() && !rule.rule.pipelines.contains(&r.pipeline) {
        return false;
    }
    // 納品管理の取引のうち、紹介料の取引と、名前でオプションと分かる取引は、案件管理と同じ判定で外す (D155)。
    // 計算から受け取る決まり (`source`) は、受け取る前に同じ判定で外している
    if rule.rule.object == ObjectKind::Deal
        && rule.rule.source.is_none()
        && DELIVERY_PIPELINES.contains(&r.pipeline.as_str())
        && crate::handlers::cs_dashboard::is_excluded_deal(&r.title, &r.stage)
    {
        return false;
    }
    // 公開中の求人がある取引には出さない (D241。読めなければ印が無いので出る)。
    // 掲載前の確認がそろった取引だけは、ほかの媒体に載せる続きとして出す (D318)
    if (rule.rule.live_listing.as_ref()).is_some_and(|l| l.hide)
        && r.prop(LIVE_LISTING) == Some("yes")
        && after_check(rule, r).is_none()
    {
        return false;
    }
    // 公開中の求人があり、確かめる求人が無い取引には出さない (D133。読めなければ印が無いので出る)
    if rule
        .rule
        .live_listing
        .as_ref()
        .is_some_and(|l| l.only_pending)
        && r.prop(LIVE_LISTING) == Some("yes")
        && r.prop(PENDING_LISTING) == Some("no")
    {
        return false;
    }
    // MTG の記録があれば出さない決まり (読めなければ印が無いので出る)
    if (rule.rule.mtg_held.as_ref()).is_some_and(|m| m.hide) && r.prop(MTG_HELD).is_some() {
        return false;
    }
    // 記録の入った取引には出さない (周回は、記録を読めたときだけ記録を付ける。読めなければ付かないので出る)
    if rule
        .rule
        .hide_when_recorded
        .as_deref()
        .is_some_and(|p| r.prop(p).is_some())
    {
        return false;
    }
    // 退職した人の名前のまま・担当が空の取引 (D193) は、担当を外して数えてあるので「担当が空でない」を見ない
    let orphan = r.prop(super::read::ORPHAN_KIND).is_some();
    let owner = rule.rule.aggregate_owner_property();
    rule.rule.conditions.iter().all(|c| {
        (orphan
            && matches!(c, Condition::NotEmpty { property } if Some(property.as_str()) == owner))
            || scope_holds(c, r, owners)
    })
}

/// `property` の担当者が、どれかのチームに入っているか
fn owner_in(
    r: &FlowRecord,
    property: &str,
    teams: &[String],
    owners: &HashMap<String, OwnerInfo>,
) -> bool {
    (r.prop(property).and_then(|id| owners.get(id)))
        .is_some_and(|o| o.teams.iter().any(|t| teams.iter().any(|x| x.trim() == t)))
}

/// 契約種別で見た、続きの契約か。空は新しい契約とみなす。どちらの一覧にも無い値なら None
fn renewal_of(r: &FlowRecord, types: &[String], new_types: &[String]) -> Option<bool> {
    let Some(kind) = r.prop(CONTRACT_TYPE).map(str::trim) else {
        return Some(false);
    };
    if types.iter().any(|t| t == kind) {
        return Some(true);
    }
    (new_types.is_empty() || new_types.iter().any(|t| t == kind)).then_some(false)
}

/// 新しい契約だけに出す決まりか
fn for_new_contract(rule: &ResolvedRule) -> bool {
    (rule.rule.conditions.iter()).any(|c| matches!(c, Condition::Renewal { renewal: false, .. }))
}

/// 契約種別が新しい契約か分からないために出さなかった取引 (ID → 契約種別)。
/// 種別が空ならこの決まりの行が出る取引だけ
pub fn unknown_kinds(
    rule: &ResolvedRule,
    records: &[FlowRecord],
    ctx: &DetectCtx,
) -> BTreeMap<String, String> {
    if !for_new_contract(rule) {
        return BTreeMap::new();
    }
    let (kinds, blank): (HashMap<String, String>, Vec<FlowRecord>) = records
        .iter()
        .filter(|r| {
            (rule.rule.conditions.iter()).any(|c| {
                matches!(c, Condition::Renewal { types, new_types, .. }
                    if renewal_of(r, types, new_types).is_none())
            }) && !in_scope(rule, r, ctx.owners)
        })
        .map(|r| {
            let mut b = r.clone();
            let kind = b.props.remove(CONTRACT_TYPE).unwrap_or_default();
            ((r.id.clone(), kind.trim().to_string()), b)
        })
        .unzip();
    (detect(rule, &blank, ctx).tasks.into_iter())
        .filter_map(|t| Some((t.object_id.clone(), kinds.get(&t.object_id)?.clone())))
        .collect()
}

/// 今いる所の条件 1 つ (時刻による条件は始まりが決まってから見るので、ここでは成り立つ)
fn scope_holds(c: &Condition, r: &FlowRecord, owners: &HashMap<String, OwnerInfo>) -> bool {
    match c {
        Condition::Empty { property } => r.prop(property).is_none(),
        Condition::NotEmpty { property } => r.prop(property).is_some(),
        Condition::EmptyOrBeforeStage { property } => day_of(r, property)
            .is_none_or(|d| current_stage_entered(r).is_some_and(|e| d < e.date_naive())),
        Condition::Eq { property, value } => r.prop(property) == Some(value.trim()),
        Condition::In { property, values } => r
            .prop(property)
            .is_some_and(|v| values.iter().any(|x| x.trim() == v)),
        Condition::SameAs {
            property,
            other,
            unless_teams,
        } => match (r.prop(property), r.prop(other)) {
            (Some(a), Some(b)) => a == b && !owner_in(r, property, unless_teams, owners),
            _ => false,
        },
        Condition::OwnerInTeam {
            property,
            teams,
            unless_teams,
        } => owner_in(r, property, teams, owners) && !owner_in(r, property, unless_teams, owners),
        Condition::FilledIn {
            stage_ids,
            properties,
        } => !stage_ids.contains(&r.stage) || properties.iter().any(|p| r.prop(p).is_some()),
        Condition::Renewal {
            renewal,
            types,
            new_types,
            stage_ids,
        } => {
            let here = stage_ids.is_empty() || stage_ids.contains(&r.stage);
            !here || renewal_of(r, types, new_types) == Some(*renewal)
        }
        Condition::AnyOf { conditions } => conditions.iter().any(|c| scope_holds(c, r, owners)),
        Condition::NoneOf { conditions } => !conditions.iter().any(|c| scope_holds(c, r, owners)),
        // 時刻による条件は始まりが決まってから見る
        Condition::DateNotPassed { .. }
        | Condition::DatePassed { .. }
        | Condition::EmptyOrPassedIn { .. }
        | Condition::NotAfterStart { .. }
        | Condition::NotSameDay { .. }
        | Condition::SpanLongerThan { .. }
        | Condition::DaysPassedSince { .. }
        | Condition::WaitUnlessStage { .. }
        | Condition::UnrecordedSinceGoLive { .. }
        | Condition::ContractNotCancelled { .. }
        | Condition::NoNextContract { .. }
        | Condition::DaysAfterStage { .. }
        | Condition::NoNewerCompanyDeal
        | Condition::NoBookingDeal
        | Condition::WinbackClear { .. }
        | Condition::NoCallClear { .. }
        | Condition::NoteOnStartDay => true,
    }
}

/// 「再契約の先」の決まりで確かめる前に、ほかの条件ですでに外れると分かっている (始まりより後に架電したなど)。
/// 確かめる取引を減らすために使う (D152)。今の値だけで決まる条件だけを見る
pub(crate) fn fails_before_winback(
    rule: &ResolvedRule,
    r: &FlowRecord,
    start: DateTime<FixedOffset>,
    today: NaiveDate,
    cal: &BusinessCalendar,
) -> bool {
    // 入れた次の日付を待っている取引 (D271)
    if held_until(rule, r, cal).is_some_and(|h| h > today) {
        return true;
    }
    rule.rule.conditions.iter().any(|c| match c {
        Condition::NotAfterStart {
            property,
            before_start_days,
        } => {
            let start = start - Duration::days(i64::from(before_start_days.unwrap_or(0)));
            r.prop(property)
                .is_some_and(|v| match (is_date_only(v), parse_hubspot_time(v)) {
                    (_, None) => false,
                    (true, Some(d)) => d.date_naive() >= start.date_naive(),
                    (false, Some(d)) => d > start,
                })
        }
        Condition::DateNotPassed {
            property,
            business_days,
        } => r
            .prop(property)
            .and_then(parse_hubspot_time)
            .is_some_and(|d| match business_days {
                Some(n) => today >= cal.add(d.date_naive(), *n),
                None => d.date_naive() < today,
            }),
        Condition::DatePassed { property } => r
            .prop(property)
            .and_then(parse_hubspot_time)
            .is_some_and(|d| d.date_naive() >= today),
        Condition::DaysAfterStage { days } => !days_after_stage(rule, r, *days),
        // どれかの項目に値がある、だけの条件
        Condition::AnyOf { conditions } => conditions
            .iter()
            .all(|c| matches!(c, Condition::NotEmpty { property } if r.prop(property).is_none())),
        _ => false,
    })
}

/// 日付の元 (ずらす前の日) が、今のステージに入った日の `days` 日後以降か
fn days_after_stage(rule: &ResolvedRule, r: &FlowRecord, days: u32) -> bool {
    let base = rule.rule.date_source().and_then(|s| read_date(&s, r));
    base.zip(current_stage_entered(r))
        .is_some_and(|(b, e)| b.date_naive() >= e.date_naive() + Duration::days(i64::from(days)))
}

/// 始まりが決まってから見る条件
fn time_conditions_hold(
    rule: &ResolvedRule,
    r: &FlowRecord,
    start: DateTime<FixedOffset>,
    ctx: &DetectCtx,
) -> bool {
    let today = ctx.today();
    rule.rule.conditions.iter().all(|c| match c {
        Condition::DateNotPassed {
            property,
            business_days,
        } => r
            .prop(property)
            .and_then(parse_hubspot_time)
            .is_none_or(|d| match business_days {
                // その日の n 営業日後 (date_offset の営業日のずれと同じ数え方) より前
                Some(n) => today < ctx.cal.add(d.date_naive(), *n),
                None => d.date_naive() >= today,
            }),
        Condition::DatePassed { property } => r
            .prop(property)
            .and_then(parse_hubspot_time)
            .is_none_or(|d| d.date_naive() < today),
        Condition::EmptyOrPassedIn {
            property,
            stage_ids,
        } => r
            .prop(property)
            .and_then(parse_hubspot_time)
            .is_none_or(|d| d.date_naive() < today && stage_ids.contains(&r.stage)),
        // 日付型の項目 (YYYY-MM-DD) は日で比べ、始まりの日にした架電でも消える
        Condition::NotAfterStart {
            property,
            before_start_days,
        } => {
            let start = start - Duration::days(i64::from(before_start_days.unwrap_or(0)));
            r.prop(property)
                .is_none_or(|v| match (is_date_only(v), parse_hubspot_time(v)) {
                    (_, None) => true,
                    (true, Some(d)) => d.date_naive() < start.date_naive(),
                    (false, Some(d)) => d <= start,
                })
        }
        Condition::DaysAfterStage { days } => days_after_stage(rule, r, *days),
        Condition::NoNewerCompanyDeal => {
            many_company_deals(r) || r.newer_company_deal != Some(true)
        }
        // 当日は、確かめた記録があっても形を変えて残す (D242)
        Condition::NotSameDay { other, .. }
            if (rule.rule.on_day.as_ref())
                .is_some_and(|d| d.property == *other && day_of(r, other) == Some(ctx.today())) =>
        {
            true
        }
        Condition::NotSameDay { property, other } => {
            let day = |p: &str| {
                r.prop(p)
                    .and_then(parse_hubspot_time)
                    .map(|t| t.date_naive())
            };
            day(property).is_none_or(|d| day(other) != Some(d))
        }
        Condition::SpanLongerThan {
            property,
            other,
            days,
        } => match (day_of(r, property), day_of(r, other)) {
            // 終わりが始まりより前 (入力の誤り) は、長さが分からないとして出す
            (Some(s), Some(e)) if e >= s => (e - s).num_days() > i64::from(*days),
            _ => true,
        },
        Condition::DaysPassedSince { .. } | Condition::WaitUnlessStage { .. } => {
            held_until(rule, r, ctx.cal).is_none_or(|h| h <= today)
        }
        Condition::UnrecordedSinceGoLive {
            property,
            stage_ids,
        } => {
            !stage_ids.contains(&r.stage)
                || (r.prop(property).is_none_or(|v| v.trim().is_empty())
                    && current_stage_entered(r)
                        .is_some_and(|d| ctx.go_live.is_none_or(|g| d.date_naive() >= g)))
        }
        Condition::ContractNotCancelled {
            pipeline,
            stage_ids,
        } => !cancelled(r, pipeline, stage_ids),
        // 確かめられない取引は、全部で 1 行の件数の決まり (J24d) だけ件数に入れる (D205)。
        // 1 件ずつ出す決まり (J24c) は、この前で数えて外している
        Condition::NoNextContract {
            pipelines,
            not_stage_ids,
        } => match has_next_contract(r, pipelines, not_stage_ids) {
            Some(next) => !next,
            None => rule.rule.aggregate == Some(super::rules::Aggregate::Total),
        },
        Condition::NoBookingDeal => r.prop(BOOKING_DEAL) == Some("no"),
        Condition::WinbackClear { .. } | Condition::NoCallClear { .. } => {
            r.prop(WINBACK) == Some("show")
        }
        Condition::NoteOnStartDay => r.prop(NOTE_ON_START_DAY) == Some("yes"),
        _ => true,
    })
}

fn contract_start(r: &FlowRecord) -> Option<NaiveDate> {
    r.prop(super::rules::CONTRACT_START)
        .and_then(parse_hubspot_time)
        .map(|t| t.date_naive())
}

/// 同じ会社・同じ契約開始日の計上の取引のうち、一番新しいものがキャンセルで、キャンセルの数がそのほかの計上の数以上か。
/// キャンセルは、元の計上を残したまま別の取引で足される。計上し直した契約と、同じ日に始まる契約がほかに続いている会社は、
/// キャンセルとみなさない (どの契約のキャンセルかは分からないので、出しておく)
///
/// 人が「閉じない（続きの契約がある）」と入れた契約と、続きの契約が計上にあると言い切れた契約は、計上の様子によらずキャンセルとみなさない
fn cancelled(r: &FlowRecord, pipeline: &str, stage_ids: &[String]) -> bool {
    if many_company_deals(r) || r.prop(CONTRACT_KEPT) == Some("yes") {
        return false;
    }
    let (Some(deals), Some(start)) = (&r.company_deals, contract_start(r)) else {
        return false;
    };
    let same: Vec<_> = deals
        .iter()
        .filter(|d| d.pipeline == pipeline && d.contract_start == Some(start))
        .collect();
    let off = |d: &CompanyDeal| stage_ids.contains(&d.stage);
    let n = same.iter().filter(|d| off(d)).count();
    n * 2 >= same.len()
        && same
            .iter()
            .max_by_key(|d| (d.created_ms, d.id.parse::<u64>().unwrap_or(0)))
            .is_some_and(|d| off(d))
}

/// 同じ会社に、この契約より後に始まる取引があるか。同じ会社の取引か契約開始日が分からなければ None
fn has_next_contract(
    r: &FlowRecord,
    pipelines: &[String],
    not_stage_ids: &[String],
) -> Option<bool> {
    if many_company_deals(r) {
        return Some(false);
    }
    let (deals, start) = (r.company_deals.as_ref()?, contract_start(r)?);
    Some(deals.iter().any(|d| {
        pipelines.contains(&d.pipeline)
            && !not_stage_ids.contains(&d.stage)
            && d.contract_start.is_some_and(|s| s > start)
    }))
}

/// [`Condition::NoBookingDeal`] の答えを読み取り側が記録に入れる所 (HubSpot の項目ではない)。
/// `"yes"` = 計上の取引が関連にある、`"no"` = 無い。調べられなかった取引には入れない
pub const BOOKING_DEAL: &str = "flow_booking_deal";

/// キャンセルの相談の後で「閉じない（続きの契約がある）」と入れたか、続きの契約が計上にあると言い切れた契約の印 (`"yes"`)。周回が記録に入れる
pub const CONTRACT_KEPT: &str = "flow_contract_kept";

/// 取引が多く付いた会社 (D134)。この件数以上の取引が付いた会社では、「別の契約がある」の見分けを使わない (仮)。
/// 何百件も取引が付いた会社では、ほかの取引のどれかが当たって、出すべき行が出なくなるため
pub const COMPANY_DEALS_LIMIT: usize = 100;

/// 取引の会社のどれかに [`COMPANY_DEALS_LIMIT`] 件以上の取引が付いていることを、読み取り側が記録に入れる所 (`"yes"`)。
/// この印がある取引は、別の契約を見る条件 (キャンセル・次の契約・同じ会社の新しい取引) を成り立つとみなし、行に注意を添える
pub const MANY_COMPANY_DEALS: &str = "flow_many_company_deals";

/// 同じ会社のほかの取引の一部が読み取りで返らず、同じ会社の新しい取引があるかを確かめられなかった取引 (`"yes"`)。
/// 読み取り側が入れ、周回が前に確かめた結果に置き換えるか、やることから外して数える
pub const COMPANY_UNVERIFIED: &str = "flow_company_unverified";

/// 退職・空の行に添える、数えている止めの理由 (決まりの条件で外していない分)
fn counted_stops(rule: &super::rules::Rule) -> String {
    let excluded = |p: &str| {
        (rule.conditions.iter())
            .any(|c| matches!(c, Condition::Empty { property } if property == p))
    };
    let mut kinds: Vec<&str> = Vec::new();
    if !excluded("bpo_3") {
        kinds.push("架電禁止");
    }
    if !excluded("bpo_4") {
        kinds.push("ブロック");
    }
    let mut parts: Vec<String> = Vec::new();
    if !kinds.is_empty() {
        parts.push(format!("{}の理由", kinds.join("・")));
    }
    if !excluded("forbidden_destination_of_call") {
        parts.push("架電禁止先の印".to_string());
    }
    if parts.is_empty() {
        return "架電禁止・ブロックの理由と、架電禁止先の印のある取引は数えていません".to_string();
    }
    format!("{}のある取引も数えています", parts.join("と、"))
}

/// 次の契約を確かめられなかった取引の言い方 (D205。全部で 1 行の件数の決まりで、件数に入れて添える。仮)
pub const UNKNOWN_NEXT_NOTE: &str =
    "契約開始日か会社が分からないか、読めず、次の契約があるかを確かめられない取引";

/// 同じ会社の新しい取引を最後に確かめた時刻 (RFC 3339)。周回が入れ、前の結果を使ってよいかを見るのに使う
pub const COMPANY_CHECKED_AT: &str = "flow_company_checked_at";

/// 「再契約の先」の一覧と同じ決まりで外すかの答え ([`Condition::WinbackClear`]。D150)。周回が入れる。
/// `show` (出してよい) / `blocked` / `contracted` / `newer` / `unread` (確かめられなかった) / `pending` (まだ確かめていない)
pub const WINBACK: &str = "flow_winback";
/// [`WINBACK`] を最後に確かめた時刻 (RFC 3339)。周回が前の答えを使ってよいかを見るのに使う
pub const WINBACK_CHECKED_AT: &str = "flow_winback_checked_at";
/// 「再契約の先」の一覧と同じ、かける前に確かめること (担当者ブロックの疑い・会社が付いていない など)。周回が入れ、行に添える
pub const WINBACK_NOTES: &str = "flow_winback_notes";
/// [`super::rules::Rule::mtg_held`] の決まりで、始まりの日以降に MTG の記録がある取引に、周回が入れる最後の MTG の日 (YYYY-MM-DD)
pub const MTG_HELD: &str = "flow_mtg_held";
/// 周回が入れる、最後の MTG の日 ([`DateSource::LastMtg`])
pub const LAST_MTG: &str = "flow_last_mtg";
/// ステージに入ったのが最後の記録よりこの日数より後なら、記録の無い MTG が後にあったとみなす (仮)
const UNRECORDED_AFTER_DAYS: i64 = 14;

/// 前の MTG の日 (D238)。契約の始まりより後の記録があればその日、無ければ今のステージに入った日 (MTG の後に
/// ステージを進めるため)。記録よりずっと後にステージが進んでいれば、記録の残らない MTG があったとみなして
/// ステージに入った日にする。どれも契約の始まりより前にはしない
fn last_mtg_day(start: &str, r: &FlowRecord) -> Option<DateTime<FixedOffset>> {
    let day = |p: &str| (r.prop(p).and_then(parse_hubspot_time)).map(|t| t.date_naive());
    let from = day(start);
    let held = day(LAST_MTG).filter(|d| from.is_none_or(|f| *d >= f));
    let moved = current_stage_entered(r).map(|t| t.date_naive());
    let last = match (held, moved) {
        (Some(h), Some(m)) if m <= h + Duration::days(UNRECORDED_AFTER_DAYS) => Some(h),
        (h, m) => h.max(m),
    };
    last.max(from).map(midnight)
}

/// MTG の記録がある行の key で、MTG の日の前に付ける印。「済み」は MTG ごとに覚える (D246)
pub const HELD_ON: &str = ":held:";

/// MTG の記録 (取引 → 最後の MTG の日) から、`mtg_held` の決まりの取引に [`MTG_HELD`] を入れる (D154)。
/// 記録が無い・始まりの日より前の記録だけの取引には入れない
pub(crate) fn mark_mtg_held(
    rule: &ResolvedRule,
    records: &mut [FlowRecord],
    last: &HashMap<String, NaiveDate>,
    cal: &BusinessCalendar,
) {
    for r in records.iter_mut() {
        match last.get(&r.id) {
            Some(day) => r.props.insert(LAST_MTG.into(), day.to_string()),
            None => r.props.remove(LAST_MTG),
        };
    }
    let Some(spec) = &rule.rule.mtg_held else {
        return;
    };
    for r in records.iter_mut() {
        r.props.remove(MTG_HELD);
        let since = match &spec.since {
            Some(src) => read_date(src, r).map(|t| t.date_naive()),
            // 行が出た日から (D246)
            None => start_with(rule, r, cal)
                .map(|t| t.date_naive())
                .map(|d| held_until(rule, r, cal).map_or(d, |h| h.max(d))),
        };
        // 今のステージに入った日が元のとき (定期 MTG) は、その日より後の記録だけを数える。
        // 同じ日の MTG は、そのステージに移すきっかけになった MTG のため (D181)
        let after = matches!(spec.since, Some(DateSource::CurrentStageEntered));
        // 前の MTG から数える決まり (定期 MTG) は、行が出た日からの記録だけを見る (D246)
        if from_last_mtg(rule) {
            let shown = start_with(rule, &without(r, LAST_MTG), cal).map(|t| t.date_naive());
            if !shown.zip(last.get(&r.id)).is_some_and(|(s, d)| *d >= s) {
                continue;
            }
        }
        if let (Some(since), Some(day)) = (since, last.get(&r.id)) {
            if *day > since || (!after && *day == since) {
                r.props.insert(MTG_HELD.into(), day.to_string());
            }
        }
    }
}

/// 前の MTG の日から数える決まり (定期 MTG。D238)
fn from_last_mtg(rule: &ResolvedRule) -> bool {
    matches!(rule.rule.date, Some(DateSource::LastMtg { .. }))
}

fn without(r: &FlowRecord, prop: &str) -> FlowRecord {
    let mut r = r.clone();
    r.props.remove(prop);
    r
}

/// MTG の記録がある取引の見方を決める (D246・D256)。
/// - 定期 MTG: 「結果を入れる」行 (元の番号のまま) と、その MTG から数えた次の行に分ける。済みにしても次の MTG は消さない
/// - 継続 MTG・定期 MTG: ほかの決まりで済みにした MTG は、記録が無いものとみなす (同じ MTG を 2 回聞かず、行は残す)
/// - 初回 MTG: そのまま
fn held_views<'a>(
    rule: &ResolvedRule,
    records: &'a [FlowRecord],
    marked: &HashMap<String, DateTime<FixedOffset>>,
) -> Vec<Cow<'a, FlowRecord>> {
    let all = || records.iter().map(Cow::Borrowed).collect();
    let Some(spec) = rule.rule.mtg_held.as_ref().filter(|m| !m.hide) else {
        return all();
    };
    if matches!(spec.since, Some(DateSource::Property { .. })) {
        return all();
    }
    let elsewhere: HashSet<(&str, &str)> = (marked.keys())
        .filter_map(|k| {
            let (head, day) = k.split_once(HELD_ON)?;
            let mut parts = head.split(':');
            (parts.next()? != rule.rule.id).then_some((parts.next()?, day))
        })
        .collect();
    let mut out = Vec::with_capacity(records.len());
    for r in records {
        let Some(day) = r.prop(MTG_HELD) else {
            out.push(Cow::Borrowed(r));
            continue;
        };
        let done = elsewhere.contains(&(r.id.as_str(), day));
        if !done && from_last_mtg(rule) {
            out.push(Cow::Owned(without(r, LAST_MTG)));
        }
        out.push(if done || from_last_mtg(rule) {
            Cow::Owned(without(r, MTG_HELD))
        } else {
            Cow::Borrowed(r)
        });
    }
    out
}

/// [`MANY_COMPANY_DEALS`] の取引の行に添える注意
pub const MANY_COMPANY_DEALS_NOTE: &str =
    "この会社には取引が多く付いていて、別の契約があるか確かめられません";

/// 取引に公開中の求人があるか (`"yes"` / `"no"`)。[`Rule::live_listing`](super::rules::Rule::live_listing) の
/// 決まりだけ読み取り側が入れる。求人を読めなければ入れない (今の形のまま出す。D133)
pub const LIVE_LISTING: &str = "flow_live_listing";

/// 取引に、掲載前に確かめる求人 ([`is_target`](super::drafts::prepublish::is_target)) があるか (`"yes"` / `"no"`)。
/// 入れ方は [`LIVE_LISTING`] と同じ
pub const PENDING_LISTING: &str = "flow_pending_listing";

/// 掲載前に確かめる求人の番号 (`,` でつなぐ)。入れ方は [`LIVE_LISTING`] と同じ
pub const CHECK_LISTINGS: &str = "flow_check_listings";

/// もう公開中の求人を確かめる、始まりの日の下限 (`YYYY-MM-DD`。[`super::read::check_froms`])。入れ方は [`LIVE_LISTING`] と同じ
pub const CHECK_FROM: &str = "flow_check_from";

/// 確かめる求人のうち「直しが要る」と入れて、まだ確認が済んでいない件数 (無ければ入れない)
pub const FIX_LISTINGS: &str = "flow_fix_listings";

/// 確かめる求人が 1 件も無い行に添える理由 (D318)
pub const NO_CHECK_LISTING: &str = "確かめる求人がまだ登録されていません";

/// 公開中の求人があり、掲載前の確認がそろった取引での行の形と、確認した日 (D318)
fn after_check<'a>(
    rule: &'a ResolvedRule,
    r: &FlowRecord,
) -> Option<(&'a super::rules::AfterCheckSpec, NaiveDate)> {
    let spec = rule.rule.live_listing.as_ref()?.after_check.as_ref()?;
    (r.prop(LIVE_LISTING) == Some("yes")).then_some(())?;
    Some((spec, day_of(r, CHECKED_ON)?))
}

/// 掲載前の確認がそろった日 ([`super::records::attach`] が付ける)
const CHECKED_ON: &str = "record:prepublish_ok";

/// 同じ会社の取引 (`r.company_deals`) だけで、次の契約を見る条件が「出さない」に決まるか。
/// 一部の取引が返らなかった回に、返った取引だけで答えが決まるかを見る。
/// キャンセルは見ない (返らない取引が計上し直しの契約なら答えが逆になるので、返った取引だけでは決まらない)
pub(crate) fn other_contracts_rule_out(rule: &ResolvedRule, r: &FlowRecord) -> bool {
    rule.rule.conditions.iter().any(|c| match c {
        Condition::NoNextContract {
            pipelines,
            not_stage_ids,
        } => has_next_contract(r, pipelines, not_stage_ids) == Some(true),
        _ => false,
    })
}

pub(crate) fn many_company_deals(r: &FlowRecord) -> bool {
    r.prop(MANY_COMPANY_DEALS) == Some("yes")
}

/// [`Condition::NoteOnStartDay`] の答えを読み取り側が記録に入れる所 (HubSpot の項目ではない)。
/// `"yes"` = 始まりの日に作られたメモがある、`"no"` = 無い。始まりの日が今日でない取引には入れない
pub const NOTE_ON_START_DAY: &str = "flow_note_on_start_day";

/// `start_when_set` の項目に今の値が入った日時を、読み取り側が記録に入れる所 (HubSpot の項目ではない)
pub const VALUE_SET_AT: &str = "flow_value_set_at";
/// 取引が最後に成約か納品管理へ入った日時 (HubSpot の項目ではない。周回が変更の履歴から入れる)。
/// これより前の「申込書を送った」・締結は、前の契約のもの (D182)
pub const CONTRACT_CLOSED_AT: &str = "flow_contract_closed_at";

/// 計算から受け取る記録のうち、その取引のことだとまだ言い切れないもの (`"yes"`)。
/// `unless_rule` で外すときは数えない (例: この商談のものか分からない申込書では、返事を待つ行を消さない。D127)
pub const UNSURE: &str = "unsure";

/// 日付だけの値 (HubSpot の日付型の項目)
fn is_date_only(v: &str) -> bool {
    let v = v.trim();
    v.len() == 10 && v.as_bytes()[4] == b'-' && v.as_bytes()[7] == b'-'
}

/// 今のステージに入った日時
pub(super) fn current_stage_entered(r: &FlowRecord) -> Option<DateTime<FixedOffset>> {
    r.prop(super::rules::CURRENT_STAGE_ENTERED)
        .and_then(parse_hubspot_time)
}

/// 始まりの日時。None なら読めない
fn start_of(rule: &ResolvedRule, r: &FlowRecord, ctx: &DetectCtx) -> Option<DateTime<FixedOffset>> {
    start_with(rule, r, ctx.cal)
}

/// `date_offset` の元の日からずらした日
fn offset_day(rule: &ResolvedRule, base: NaiveDate, cal: &BusinessCalendar) -> Option<NaiveDate> {
    let off = rule.rule.offset?;
    Some(match (off.business, off.days) {
        (true, n @ 0..) => cal.add(base, n as u32),
        (true, n) => cal.sub(base, n.unsigned_abs()),
        (false, n) => base + Duration::days(n.into()),
    })
}

/// 「〜まで」の期限の日。休みなら前の営業日に寄せる (D233)。寄せると動かし始める日より前になり、後ろなら当日以降に
/// なる日 (年末年始の休みに満了した契約など) は、畳まれて見えなくならないよう後の営業日にする (D183)
fn deadline(d: NaiveDate, ctx: &DetectCtx) -> NaiveDate {
    let (back, next) = (ctx.cal.on_or_before(d), ctx.cal.on_or_after(d));
    match ctx.go_live {
        Some(g) if back < g && next >= g => next,
        _ => back,
    }
}

/// 始まりの日時 (読み取り側も使う。暦だけで決まる)
pub fn start_with(
    rule: &ResolvedRule,
    r: &FlowRecord,
    cal: &BusinessCalendar,
) -> Option<DateTime<FixedOffset>> {
    let base = read_date(&rule.rule.date_source()?, r).or_else(|| {
        rule.rule
            .start_fallback_property
            .as_deref()
            .and_then(|p| read_date(&DateSource::Property { property: p.into() }, r))
    })?;
    match rule.rule.kind {
        RuleKind::InStage => Some(base),
        RuleKind::DateOffset => {
            let d = offset_day(rule, base.date_naive(), cal)?;
            Some(midnight(match rule.rule.lead_business_days {
                Some(n) => cal.sub(cal.on_or_before(d), n),
                None => d,
            }))
        }
        RuleKind::Calendar => None,
    }
}

/// 人が「申込書が返った日」を入れて出した J13 の、key の末尾
pub(super) const BY_HAND: &str = ":hand";

/// 行の key を (取引, 始まり, 末尾) に分ける。決まり `rule_id` の行でなければ None
pub(super) fn split_key<'a>(
    rule_id: &str,
    key: &'a str,
) -> Option<(&'a str, DateTime<FixedOffset>, &'a str)> {
    let (deal, rest) = (key.strip_prefix(rule_id)?.strip_prefix(':')?).split_once(':')?;
    let (ts, suffix) = rest.split_at(rest.find(':').unwrap_or(rest.len()));
    let start = DateTime::from_timestamp(ts.parse().ok()?, 0)?;
    Some((deal, start.with_timezone(&jst()), suffix))
}

/// 済みにした申込書の行 (J13) の印 1 つ。key は `J13:<取引>:<締結の時刻>` に、この商談の書類だと
/// 確かめられたときだけ `:doc:<書類の ID>`、人が返った日を入れた行なら [`BY_HAND`] が付く
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DoneMark {
    /// この商談のものだと確かめられていた
    pub sure: bool,
    /// 人が「返った日」を入れた行だった
    pub by_hand: bool,
    /// 元の行の始まり (申込書の締結か、返った日)
    pub start: DateTime<FixedOffset>,
    pub done_at: DateTime<FixedOffset>,
}

/// 決まり `rule_id` の行を済みにした取引と、その印。今の契約のもの (締結が `closed_at` より後) だけ。
/// いくつもあれば、この商談のものだと確かめられたもの、次に締結の新しいもの。
/// `marked` は判定と同じ [`DetectCtx::marked`]
pub(super) fn done_marks(
    marked: &HashMap<String, DateTime<FixedOffset>>,
    rule_id: &str,
    closed_at: impl Fn(&str) -> Option<DateTime<FixedOffset>>,
) -> HashMap<String, DoneMark> {
    let mut out: HashMap<String, DoneMark> = HashMap::new();
    for (key, done_at) in marked {
        let Some((deal, start, suffix)) = split_key(rule_id, key) else {
            continue;
        };
        let by_hand = suffix == BY_HAND;
        let m = DoneMark {
            sure: by_hand || suffix.starts_with(":doc:"),
            by_hand,
            start,
            done_at: *done_at,
        };
        if closed_at(deal).is_some_and(|c| m.start < c) {
            continue;
        }
        let old = out.entry(deal.to_string()).or_insert(m);
        if (old.sure, old.start) < (m.sure, m.start) {
            *old = m;
        }
    }
    out
}

/// 元の行が「済み」の取引だけを残し (D170)、期限を元の行の始まりと済みにした日の遅い方から数える (D182)
pub(super) fn keep_after_done(records: &mut Vec<FlowRecord>, marks: &HashMap<String, DoneMark>) {
    records.retain_mut(|r| {
        let Some(m) = marks.get(&r.id) else {
            return false;
        };
        let from = m.start.max(m.done_at);
        r.props.insert(VALUE_SET_AT.into(), from.to_rfc3339());
        // どの申込書の分かを番号に入れる。違う申込書だったと済みにしても、本物が返れば新しい行が出る。
        // 済みにした時刻は入れない (元の行を戻して押し直しても、番号は変わらない)
        let doc = if m.sure { ":doc" } else { "" };
        r.key_suffix = format!(":{}{doc}", m.start.timestamp());
        let check = if m.sure {
            ""
        } else {
            "。この商談の申込書かを確かめる"
        };
        r.title = format!(
            "{}（{} {}{check}）",
            r.title.trim(),
            if m.by_hand {
                "申込書が返った日"
            } else {
                "申込書の締結"
            },
            m.start.format("%m/%d")
        );
        true
    });
}

/// 日付の元を読む (始まりの日時・`date_offset` の元の日は全部ここを通る)。
/// HR_HR 側の記録 (`record:first_mtg_date` など) は、周回が項目と同じ形で値に混ぜる ([`super::records::attach`])
pub fn read_date(src: &DateSource, r: &FlowRecord) -> Option<DateTime<FixedOffset>> {
    match src {
        DateSource::Property { property } => r.prop(property).and_then(parse_hubspot_time),
        DateSource::CurrentStageEntered => current_stage_entered(r),
        DateSource::LastMtg { start } => last_mtg_day(start, r),
        DateSource::LatestOf { properties } => (properties.iter())
            .filter_map(|p| r.prop(p).and_then(parse_hubspot_time))
            .max(),
        DateSource::NextAction {
            next,
            idle,
            idle_days,
        } => {
            let entered = current_stage_entered(r)?;
            let last = |props: &[String]| {
                props
                    .iter()
                    .filter_map(|p| r.prop(p).and_then(parse_hubspot_time))
                    .max()
            };
            // 今のステージに入る前の日が残っているだけのものは、予定とみなさない
            if let Some(n) = last(next).filter(|n| n.date_naive() >= entered.date_naive()) {
                return Some(midnight(n.date_naive()));
            }
            let moved = last(idle).map_or(entered, |i| i.max(entered));
            Some(midnight(
                moved.date_naive() + Duration::days(i64::from(*idle_days)),
            ))
        }
    }
}

/// `month_window` の期限: `d` の月の `until_day` 日 (無い月は月末) までの最後の営業日
fn window_end(w: &MonthWindow, d: NaiveDate, cal: &BusinessCalendar) -> NaiveDate {
    let last = d
        .with_day(w.until_day)
        .unwrap_or_else(|| add_month(d.with_day(1).unwrap_or(d)) - Duration::days(1));
    if cal.is_business_day(last) {
        last
    } else {
        cal.sub(last, 1)
    }
}

/// 出す日 (始まり + 「この営業日を過ぎてから」)
fn visible_from(rule: &ResolvedRule, start: NaiveDate, ctx: &DetectCtx) -> NaiveDate {
    if let Some(w) = &rule.rule.due.month_window {
        let from = start.with_day(w.from_day).unwrap_or(start);
        return if start <= window_end(w, start, ctx.cal) {
            start.max(from)
        } else {
            start
        };
    }
    let day = match rule.rule.show_after_business_days {
        0 => start,
        n => ctx.cal.add(start, n),
    };
    // 毎週の曜日から出す決まりは、次のその曜日 (休みならその後の営業日) まで待つ
    match rule.rule.show_on.as_deref().and_then(parse_weekday) {
        Some(w) => {
            let wait = w.num_days_from_monday() + 7 - day.weekday().num_days_from_monday();
            ctx.cal
                .on_or_after(day + Duration::days(i64::from(wait % 7)))
        }
        None => day,
    }
}

fn due_of(
    rule: &ResolvedRule,
    r: Option<&FlowRecord>,
    visible: NaiveDate,
    ctx: &DetectCtx,
) -> NaiveDate {
    // 定期 MTG の「結果を入れる」行は、その MTG の翌営業日。ステージを動かさない取引で、最初の回の期限のままに
    // なり、「前から残っているもの」に畳まれないように
    if let Some(d) = r
        .filter(|_| from_last_mtg(rule))
        .and_then(|r| day_of(r, MTG_HELD))
    {
        return ctx.cal.on_or_after(d + Duration::days(1));
    }
    if let Some(d) = rule
        .rule
        .due
        .property
        .as_deref()
        .and_then(|p| r?.prop(p))
        .and_then(parse_hubspot_time)
    {
        // 期限の日が出す日より前なら、出す日を期限にする (D180)
        let day = match rule.rule.due.before_business_days {
            0 => deadline(d.date_naive(), ctx),
            n => ctx.cal.sub(d.date_naive(), n),
        };
        return day.max(visible);
    }
    if let Some((e, d)) = (rule.rule.due.empty.as_ref())
        .and_then(|e| Some((e, parse_hubspot_time(r?.prop(&e.property)?)?)))
    {
        return ctx.cal.add(d.date_naive(), e.business_days).max(visible);
    }
    if rule.rule.lead_business_days.is_some() {
        let day = (rule.rule.date_source())
            .and_then(|s| read_date(&s, r?))
            .and_then(|b| offset_day(rule, b.date_naive(), ctx.cal));
        if let Some(d) = day {
            return deadline(d, ctx).max(ctx.cal.on_or_after(visible));
        }
    }
    if let Some(w) = &rule.rule.due.month_window {
        let end = window_end(w, visible, ctx.cal);
        return if visible <= end {
            end
        } else {
            ctx.cal.on_or_after(visible + Duration::days(1))
        };
    }
    if rule.rule.due.month_end {
        ctx.cal.month_end_from(visible)
    } else {
        ctx.cal.add(visible, rule.rule.due.business_days)
    }
}

/// [`super::rules::Assignee::RoleWhile`] の条件が成り立つ取引か
fn role_while_holds(
    w: &super::rules::RoleWhile,
    r: &FlowRecord,
    owners: &HashMap<String, OwnerInfo>,
) -> bool {
    r.pipeline == w.pipeline && w.conditions.iter().all(|c| scope_holds(c, r, owners))
}

/// 担当 (メール, 名前, 決まらず fallback に出したか, どこから決めたか, 担当が退職・空のため代わりに出した役割)
fn assignee_of(
    rule: &ResolvedRule,
    r: Option<&FlowRecord>,
    ctx: &DetectCtx,
) -> (
    Option<String>,
    Option<String>,
    bool,
    AssigneeSource,
    Option<String>,
) {
    let role_of = |role: &str| {
        let pick = |m: &BTreeMap<String, String>| {
            m.get(role)
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty())
        };
        let (email, source) = match (pick(ctx.roles), pick(ctx.role_candidates)) {
            (Some(e), _) => (e, AssigneeSource::Confirmed),
            (None, Some(e)) => (e, AssigneeSource::Candidate),
            (None, None) => return None,
        };
        Some((Some(email), Some(role.to_string()), false, source, None))
    };
    for a in &rule.rule.assignee {
        match a {
            Assignee::RoleWhile(w) => {
                if r.is_some_and(|r| role_while_holds(w, r, ctx.owners)) {
                    match role_of(&w.role) {
                        Some(got) => return got,
                        None => break,
                    }
                }
            }
            // 担当の項目の人が退職した・空のときの代わり (D193)。確かめた役割だけ (候補の人には出さない)。
            // 担当者の一覧をまだ一度も読めていない (空) 間は、今いる担当も退職に見えるので使わない
            Assignee::Instead(role) if !ctx.owners.is_empty() => {
                if let Some(e) = ctx
                    .roles
                    .get(role)
                    .map(|e| e.trim().to_string())
                    .filter(|e| !e.is_empty())
                {
                    return (
                        Some(e),
                        Some(role.clone()),
                        false,
                        AssigneeSource::Instead,
                        Some(role.clone()),
                    );
                }
            }
            Assignee::Instead(_) => {}
            Assignee::OwnerProperty(p) => {
                // 退職した人は担当にしない (次の決め方へ。最後は fallback)
                if let Some(o) = r.and_then(|r| r.prop(p)).and_then(|id| ctx.owners.get(id)) {
                    if o.active && !o.email.trim().is_empty() {
                        return (
                            Some(o.email.clone()),
                            Some(o.name.clone()),
                            false,
                            AssigneeSource::DealField,
                            None,
                        );
                    }
                }
            }
            Assignee::Role(role) => {
                if let Some(got) = role_of(role) {
                    return got;
                }
            }
        }
    }
    let fb = ctx.fallback_email.trim();
    (
        (!fb.is_empty()).then(|| fb.to_string()),
        None,
        true,
        AssigneeSource::Fallback,
        None,
    )
}

/// 担当が退職・空のため、役割の人に代わりに出した行のやること (D193・D194)
pub const INSTEAD_ACTION: &str = "担当が退職・空です。HubSpot で担当を付け直してください";
/// 代わりに受けた行の種類の名前の後ろに付ける文字 (D193)
pub const INSTEAD_LABEL: &str = "（担当の付け直し）";
/// MTG の記録がある行の種類の名前の後ろに付ける文字 (D246)
pub const HELD_LABEL: &str = "（結果を入れる）";

pub(super) fn hubspot_url(object: ObjectKind, id: &str, portal: &str) -> String {
    if id.is_empty() {
        return format!("https://app.hubspot.com/contacts/{portal}/objects/0-3/views/all/list");
    }
    match object {
        ObjectKind::Deal => {
            crate::hubspot::deep_link::record_url(portal, crate::hubspot::RecordType::Deal, id)
        }
        ObjectKind::Applicant => {
            format!("https://app.hubspot.com/contacts/{portal}/record/0-421/{id}/")
        }
    }
}

fn object_type(o: ObjectKind) -> FlowObjectType {
    match o {
        ObjectKind::Deal => FlowObjectType::Deal,
        ObjectKind::Applicant => FlowObjectType::Applicant,
    }
}

/// 「済み」を日付ごとに覚える決まり (`done_per_date`) の、key の末尾の日付の前に付ける印
const DONE_ON: &str = ":on:";

/// 全部で 1 行の集計 ([`Aggregate::Total`]) の key で、担当者 ID の代わりに入れる文字
pub const TOTAL_KEY: &str = "all";

/// 動かし始める前から残っていた集計の行の key の末尾
pub const CARRIED_SUFFIX: &str = ":before";

/// 動かし始める日 (`go_live_date`) より前から残っていたか (D108: 始まりも期限もその日より前のものだけ。
/// 期限がその日以降なら普通の行にし、過ぎれば期限切れに数える)
fn is_carried(start: DateTime<FixedOffset>, due: NaiveDate, ctx: &DetectCtx) -> bool {
    ctx.go_live
        .is_some_and(|g| start.date_naive() < g && due < g)
}

/// 集計の行 (記録の項目で期限を決めない行) で、期限が動かし始める日以降になる最初の始まりの日。
/// これより前に始まった分は始まりも期限も前なので畳み、これ以降は普通に出す (D108)。
/// 担当ごとの件数 (Search の total) を 2 つに分けて数えるときの境目に使う
pub fn carry_split_day(
    rule: &ResolvedRule,
    go_live: Option<NaiveDate>,
    cal: &BusinessCalendar,
) -> Option<NaiveDate> {
    let g = go_live?;
    let due = |start: NaiveDate| {
        let visible = match rule.rule.show_after_business_days {
            0 => start,
            n => cal.add(start, n),
        };
        if rule.rule.due.month_end {
            cal.month_end_from(visible)
        } else {
            cal.add(visible, rule.rule.due.business_days)
        }
    };
    // 期限は始まりについて減らないので、動かし始める日からさかのぼる (1 年で止める)
    let mut d = g;
    for _ in 0..366 {
        let prev = d - chrono::Duration::days(1);
        if due(prev) < g {
            break;
        }
        d = prev;
    }
    Some(d)
}

/// `days_passed_since` の条件の日 (その日付の n 日後) の一番遅い日。この日より前には出さない (D139)。
/// `unless_after` の日付より後の日付 (契約開始が満了より後などの入力の誤り) は、待たない。
/// `start_when_set` の項目に値が入った日もここに入る (D169)
fn held_until(rule: &ResolvedRule, r: &FlowRecord, cal: &BusinessCalendar) -> Option<NaiveDate> {
    rule.rule
        .conditions
        .iter()
        .filter_map(|c| match c {
            Condition::DaysPassedSince {
                property,
                days,
                unless_after,
            } => {
                let d = day_of(r, property)?;
                if unless_after
                    .as_deref()
                    .and_then(|p| day_of(r, p))
                    .is_some_and(|end| d > end)
                {
                    return None;
                }
                Some(d + Duration::days(i64::from(*days)))
            }
            Condition::WaitUnlessStage {
                property,
                business_days,
                stage_ids,
            } => {
                if stage_ids.contains(&r.stage) {
                    return None;
                }
                Some(cal.add(day_of(r, property)?, *business_days))
            }
            _ => None,
        })
        .chain(day_of(r, VALUE_SET_AT))
        .max()
}

/// 商談の日の項目 (行に添えて出す)
const MEETING_DATE: &str = "scheduled_business_meeting_date";

/// 日付の項目を日本時間の日にする (空・読めない値は無し)
fn day_of(r: &FlowRecord, property: &str) -> Option<NaiveDate> {
    let at = parse_hubspot_time(r.prop(property)?)?;
    Some(at.with_timezone(&jst()).date_naive())
}

/// 決まりの `keep_if_on_or_after_go_live` の日付が動かし始める日以降なら、見せる期限の下限を返す
/// (D116・D117: 動かし始める日と「その日付の n 営業日前」の遅い方)。畳んでよい行は無し。
/// 古い分を件数だけにする決まり (`old_as_count`) は、範囲の中の分をいつも出す (D131)
fn kept_due(rule: &ResolvedRule, r: Option<&FlowRecord>, ctx: &DetectCtx) -> Option<NaiveDate> {
    let g = ctx.go_live?;
    if rule.rule.old_as_count.is_some() {
        return Some(g);
    }
    let day = day_of(r?, rule.rule.keep_if_on_or_after_go_live.as_deref()?)?;
    if day < g {
        return None;
    }
    Some(match rule.rule.keep_due_business_days_before {
        Some(n) => g.max(ctx.cal.sub(day, n)),
        None => g,
    })
}

struct Base {
    key: String,
    object_id: String,
    title: String,
    start: DateTime<FixedOffset>,
    visible: NaiveDate,
    count: Option<u32>,
}

fn make_task(rule: &ResolvedRule, b: Base, r: Option<&FlowRecord>, ctx: &DetectCtx) -> FlowTask {
    // 集計の行は代表の記録の項目で期限を決めない
    let one = r.filter(|_| b.count.is_none());
    let due = due_of(rule, one, b.visible, ctx);
    // 確認した日から数える (公開中の求人は、元の期限を過ぎてから確かめることが多い)
    let due = match one.and_then(|r| after_check(rule, r)) {
        Some((s, day)) => due.max(ctx.cal.add(day, s.business_days)),
        None => due,
    };
    let on_day = (rule.rule.on_day.as_ref())
        .filter(|d| one.and_then(|r| day_of(r, &d.property)) == Some(ctx.today()));
    let due = if on_day.is_some() { ctx.today() } else { due };
    let (email, name, missing, source, instead) = assignee_of(rule, r, ctx);
    // 商談日が動かし始める日以降なら畳まず、期限が動かし始める日より前なら直す (D116・D117)
    let kept = kept_due(rule, one, ctx);
    let due = match (kept, ctx.go_live) {
        (Some(d), Some(g)) if due < g => d,
        _ => due,
    };
    let carried = kept.is_none() && is_carried(b.start, due, ctx);
    let held = (rule.rule.mtg_held.as_ref()).and(one.and_then(|r| r.prop(MTG_HELD)));
    FlowTask {
        // 代わりに受けた行は、その行を開く (HubSpot へは「HubSpot で開く」1 つ。朝の知らせの「開く」も、この行に行く)
        app_url: Some(match &instead {
            Some(_) => super::links::row_url(&b.key),
            None => super::links::app_url(rule, &b.key, &b.object_id),
        }),
        key: b.key,
        junction: rule.junction().to_string(),
        // MTG の記録がある行 (結果がまだ) は、種類の名前でも分ける (朝の知らせは名前で束ねる。D181・D246)
        // 担当が退職・空のため代わりに受けた行も、種類の名前で分ける (朝の知らせで付け直しの行と分かるように)
        junction_label: if instead.is_some() {
            format!("{}{INSTEAD_LABEL}", rule.rule.label)
        } else if let Some(d) = on_day {
            d.label.clone()
        } else if held.is_some() {
            format!("{}{HELD_LABEL}", rule.rule.label)
        } else {
            rule.rule.label.clone()
        },
        step_from: rule.rule.step_from.clone(),
        // 担当が退職・空のため代わりに受けた行は、担当を付け直してもらうだけ (D194)。
        // 下書き・「済み」は出さず、取引を HubSpot で開く
        action: match &instead {
            Some(_) => INSTEAD_ACTION.to_string(),
            None => {
                let note = one.and_then(|r| {
                    rule.rule.assignee.iter().find_map(|a| match a {
                        Assignee::RoleWhile(w) if role_while_holds(w, r, ctx.owners) => {
                            Some(&w.note)
                        }
                        _ => None,
                    })
                });
                let action = on_day.map_or_else(|| row_action(rule, one), |d| d.action.clone());
                match note {
                    Some(n) => format!("{action}（{n}）"),
                    None => action,
                }
            }
        },
        assignee_email: email,
        assignee_name: name,
        assignee_missing: missing,
        assignee_source: source,
        has_draft: instead.is_none() && super::drafts::has_draft(&rule.rule.id),
        object_type: object_type(rule.rule.object),
        hubspot_url: hubspot_url(rule.rule.object, &b.object_id, ctx.portal_id),
        object_id: b.object_id,
        title: b.title,
        started_at: iso(b.start),
        due_on: due.format("%Y-%m-%d").to_string(),
        // 動かし始める前から残っていたものは、期限切れに数えない
        overdue_days: if carried {
            0
        } else {
            ctx.cal.between(due, ctx.today())
        },
        count: b.count,
        carried_count: None,
        meeting_on: one
            .and_then(|r| day_of(r, MEETING_DATE))
            .map(|d| d.to_string()),
        ends_on: one
            .filter(|_| rule.for_consultant())
            .and_then(|r| day_of(r, super::rules::CONTRACT_END))
            .map(|d| d.to_string()),
        can_mark_done: instead.is_none() && (rule.rule.can_mark_done || held.is_some()),
    }
}

/// 契約種別が空の取引の行に添える文
pub const ASSUMED_NEW: &str = "契約種別が空なので、新しい契約とみなしています";

/// 行のやること。公開中の求人がある取引は決まりの文を置き換え (D133)、別の契約を見分けられない取引には注意を添える (D134)
fn row_action(rule: &ResolvedRule, r: Option<&FlowRecord>) -> String {
    let live = (rule.rule.live_listing.as_ref())
        .and_then(|l| l.action.as_deref())
        .filter(|_| r.is_some_and(|r| r.prop(LIVE_LISTING) == Some("yes")));
    let short = (rule.rule.short_contract.as_ref())
        .filter(|s| {
            r.is_some_and(|r| {
                let from = day_of(r, &s.property);
                let near = s.within_days.is_none_or(|n| {
                    // 行の始まり。営業日でずらす決まりでは休みの分だけ前後する
                    from.zip(start_with(rule, r, &BusinessCalendar::default()))
                        .is_some_and(|(f, at)| at.date_naive() <= f + Duration::days(n.into()))
                });
                near && s.is_short(from, day_of(r, &s.other)) == Some(true)
            })
        })
        .map(|s| s.action.as_str());
    // MTG の記録があるのに、結果 (ステージ・ヨミ) がまだ (D154・D246)
    let held = (rule.rule.mtg_held.as_ref())
        .zip(r.and_then(|r| r.prop(MTG_HELD)))
        .map(|(m, day)| format!("{}（{day} の MTG の記録があります）", m.action));
    let checks = (rule.rule.live_listing.as_ref()).is_some_and(|l| l.only_pending);
    let fixes = r.filter(|_| checks).and_then(|r| r.prop(FIX_LISTINGS));
    let none = checks
        && r.is_some_and(|r| {
            r.prop(LIVE_LISTING) == Some("no") && r.prop(PENDING_LISTING) == Some("no")
        });
    let after = r.and_then(|r| after_check(rule, r)).map(|(s, _)| s);
    let mut base = match held {
        Some(h) => h,
        None if fixes.is_some() => format!(
            "今の求人を直してから、確認の記録を入れる（直しが要る求人が {} 件）",
            fixes.unwrap_or_default()
        ),
        None if none => format!("{}（{NO_CHECK_LISTING}）", rule.rule.action),
        None if after.is_some() => after.map(|s| s.action.clone()).unwrap_or_default(),
        None => live.or(short).unwrap_or(&rule.rule.action).to_string(),
    };
    // 「再契約の先」の一覧と同じ、かける前に確かめること (D150)
    if let Some(notes) = r.and_then(|r| r.prop(WINBACK_NOTES)) {
        base = format!("{base}（{notes}）");
    }
    if for_new_contract(rule) && r.is_some_and(|r| r.prop(CONTRACT_TYPE).is_none()) {
        base = format!("{base}（{ASSUMED_NEW}）");
    }
    match r {
        Some(r)
            if many_company_deals(r)
                && rule
                    .rule
                    .conditions
                    .iter()
                    .any(Condition::uses_other_contracts) =>
        {
            format!("{base}（{MANY_COMPANY_DEALS_NOTE}）")
        }
        _ => base,
    }
}

fn record_title(rule: &ResolvedRule, r: &FlowRecord) -> String {
    match rule.rule.object {
        ObjectKind::Applicant => format!("応募 {}", r.id),
        ObjectKind::Deal => {
            let t = r.title.trim();
            if t.is_empty() {
                format!("取引 {}", r.id)
            } else {
                t.to_string()
            }
        }
    }
}

/// 行の番号に始まりの代わりに使う日を、計算する側が記録に入れる所 (HubSpot の項目ではない)。
/// 始まりが動いても「済み」を保ち、新しい分が来たときだけ別の行にする (応募の報告。D210)
pub const KEY_DAY: &str = "flow_key_day";

/// 月に 1 回の集計の行 (`month_from_day`) の key で、月の前に付ける印 (D248)
pub const MONTH_ON: &str = ":month:";

/// `month_from_day` の決まりの、今月の出す日。その日より前なら None
fn month_start(rule: &ResolvedRule, ctx: &DetectCtx) -> Option<NaiveDate> {
    let day = rule.rule.month_from_day?;
    let from = ctx.cal.on_or_after(ctx.today().with_day(day)?);
    (ctx.today() >= from).then_some(from)
}

/// もう一度出した行の題に添える文 (D191)
pub const REDO_NOTE: &str = "前に済みにしたが、まだ動いていない";

/// `done_at` に「済み」にした行を、もう一度出す日 (D191)。出し直さない行なら None
fn redo_day(
    rule: &ResolvedRule,
    key: &str,
    r: &FlowRecord,
    done_at: DateTime<FixedOffset>,
    cal: &BusinessCalendar,
) -> Option<NaiveDate> {
    // MTG の結果を済みにしても、ステージが前のままの行 (D256)
    if key.contains(HELD_ON) {
        let days = rule.rule.mtg_held.as_ref()?.redo_business_days?;
        return Some(cal.add(done_at.with_timezone(&jst()).date_naive(), days));
    }
    let s = rule.rule.redo_after_done.as_ref()?;
    if !key.ends_with(&s.key_end) {
        return None;
    }
    let after = cal.add(done_at.with_timezone(&jst()).date_naive(), s.business_days);
    let not_before = (s.not_before.as_ref())
        .and_then(|b| Some(cal.add(day_of(r, &b.property)?, b.business_days)));
    Some(not_before.map_or(after, |d| d.max(after)))
}

/// 古い分を数えない線 (D273) で外した件数の知らせ。外していなければ None
pub fn stale_note(rule: &ResolvedRule, left_out: u32) -> Option<String> {
    let s = rule.rule.stale.as_ref().filter(|_| left_out > 0)?;
    Some(format!(
        "最後の動きが{}より前の {left_out} 件は数えていません",
        s.span()
    ))
}

/// 決まり 1 つを判定する。
pub fn detect(rule: &ResolvedRule, records: &[FlowRecord], ctx: &DetectCtx) -> RuleOutput {
    let mut out = RuleOutput::default();
    let today = ctx.today();
    if rule.rule.kind == RuleKind::Calendar {
        out.tasks.extend(calendar_tasks(rule, ctx));
        return out;
    }
    let cutoff = rule.cutoff(today, ctx.default_lookback_days);
    // 預かりは担当ごとの件数の決まりから作る (読み取り側の apply_holding)。ここでは何も出さない
    // ユニット長ごとの行は、所属を使って別に作る (`unit_rows::attend_rows`)
    if matches!(
        rule.rule.aggregate,
        Some(Aggregate::Holding | Aggregate::UnitLead)
    ) {
        return out;
    }
    // 月に 1 回の集計は、その日が来るまで出さない (D248)
    let monthly = month_start(rule, ctx);
    if rule.rule.month_from_day.is_some() && monthly.is_none() {
        return out;
    }
    // 毎日数え直す行 (再架電日が来た取引。D247) は、今日の分として出す
    let daily = rule.rule.source.is_some_and(|s| s.is_recall());
    // 集計: (分ける値, 動かし始める前からか) → (件数, 一番早い始まり, 一番早く出た日, 代表の記録,
    // かける前に確かめることのある件数, 退職した人の名前のまま・担当が空の取引ならそのうち退職した人の分の件数)
    #[allow(clippy::type_complexity)]
    let mut groups: BTreeMap<
        (String, bool),
        (
            u32,
            DateTime<FixedOffset>,
            NaiveDate,
            &FlowRecord,
            u32,
            Option<u32>,
        ),
    > = BTreeMap::new();
    // 全部で 1 行の件数の決まりで、次の契約を確かめられなかった件数 (動かし始める前からか → 件数。D205)
    let mut unknown_of: HashMap<bool, u32> = HashMap::new();
    // 日付ごとに「済み」を覚える決まり (D171) の、済みにした key (日付を除いた key → 済みにした日付)
    let mut done_dates: HashMap<&str, Vec<&str>> = HashMap::new();
    if rule.rule.done_per_date.is_some() {
        for k in ctx.marked.keys() {
            let (base, on) = k.split_once(DONE_ON).unwrap_or((k, ""));
            done_dates.entry(base).or_default().push(on);
        }
    }
    let mut seen = HashSet::new();
    let views = held_views(rule, records, ctx.marked);
    for r in &views {
        let r = r.as_ref();
        if !seen.insert((
            r.id.as_str(),
            r.key_suffix.as_str(),
            r.prop(MTG_HELD).is_some(),
        )) || !in_scope(rule, r, ctx.owners)
        {
            continue;
        }
        let Some(start) = start_of(rule, r, ctx) else {
            // date_offset の元の日 (商談日など) が空なのは「この決まりの対象でない」なので数えない
            let date_missing = rule.rule.kind == RuleKind::DateOffset
                && matches!(
                    rule.rule.date,
                    Some(DateSource::Property { .. } | DateSource::LatestOf { .. })
                )
                && rule.rule.start_fallback_property.is_none();
            if !date_missing {
                out.missing_start += 1;
            }
            continue;
        };
        let start_day = start.date_naive();
        if rule
            .old_before(today, ctx.default_lookback_days)
            .is_some_and(|b| start_day >= b)
        {
            continue;
        }
        // 退職した人の名前のまま・担当が空の取引 (D193) は、範囲より前からの分も数えてある (担当が空の分は下限なし)
        let orphan = r.prop(super::read::ORPHAN_KIND).is_some();
        // 古い分だけが残った件数の行 (D273) は出さない (外した件数は周回が知らせる)
        if r.weight == Some(0) {
            continue;
        }
        if start_day < cutoff && !orphan {
            // 今日の時点で消える記録 (過ぎた商談など) は、止まっているとは数えない
            if time_conditions_hold(rule, r, start, ctx) {
                out.out_of_range += 1;
            }
            continue;
        }
        // 「この日付から n 日たつまで出さない」決まり (D139) は、その日を始まりにする。
        // 期限と「前から残っているもの」の判定も、元の始まりとその日の遅い方から決める (key は元の始まりのまま)
        let key_start = day_of(r, KEY_DAY).map_or(start, midnight);
        let start = match held_until(rule, r, ctx.cal) {
            Some(h) if h > start_day => midnight(h),
            _ => start,
        };
        let visible = visible_from(rule, start.date_naive(), ctx);
        if today < visible {
            continue;
        }
        let unknown_next = rule.rule.conditions.iter().any(|c| {
            matches!(c, Condition::NoNextContract { pipelines, not_stage_ids }
                if has_next_contract(r, pipelines, not_stage_ids).is_none())
        });
        // 全部で 1 行の件数の決まり (J24d) は、確かめられない分も件数に入れて理由を添える (D205)
        let total = rule.rule.aggregate == Some(Aggregate::Total);
        if unknown_next && !total {
            out.unverified += 1;
            continue;
        }
        if !time_conditions_hold(rule, r, start, ctx) {
            continue;
        }
        if let Some(agg) = rule.rule.aggregate {
            // 退職・空の取引の行は、古い分も「前から残っているもの」に畳まず、事業部長の普通の件数の行にする (D193)。
            // 動かし始める日より前に始まった分は、動かし始める日に始まったものとして期限を決める
            let (start, visible) = match ctx.go_live.filter(|g| orphan && start.date_naive() < *g) {
                _ if daily => (midnight(today), today),
                _ if monthly.is_some() => {
                    let from = monthly.unwrap_or(today);
                    (midnight(from), from)
                }
                Some(g) => (midnight(g), visible.max(g)),
                None => (start, visible),
            };
            // 退職した人の名前のまま (true)・担当が空 (false) の、前から残っている分
            let mut left_by: Option<bool> = None;
            let group = match agg {
                Aggregate::Owner
                | Aggregate::OwnerRows
                | Aggregate::Holding
                | Aggregate::UnitLead => {
                    let owner = (rule.rule.aggregate_owner_property())
                        .and_then(|p| r.prop(p))
                        .unwrap_or("");
                    // 「前から残っている分」は、退職した人ごとに分けず、担当が空の分と 1 行にする (D263)
                    let left = rule.old_of.is_some()
                        && (ctx.owners.get(owner)).map_or(owner.is_empty(), |o| !o.active);
                    left_by = left.then_some(!owner.is_empty());
                    if left { "" } else { owner }.to_string()
                }
                Aggregate::Total | Aggregate::CountTotal => TOTAL_KEY.to_string(),
                Aggregate::ImportName => import_name(
                    r.prop("hs_object_source"),
                    r.prop("hs_object_source_detail_1"),
                ),
            };
            // 集計の行の期限は代表の記録の項目で決めない (make_task と同じ)
            // 「前から残っている分」と月に 1 回の行は、前からの分を分けない (1 行だけ)
            let carried = rule.old_of.is_none()
                && monthly.is_none()
                && is_carried(start, due_of(rule, None, visible, ctx), ctx);
            let e = groups
                .entry((group, carried))
                .or_insert((0, start, visible, r, 0, None));
            e.0 += r.weight.unwrap_or(1);
            if unknown_next {
                *unknown_of.entry(carried).or_default() += r.weight.unwrap_or(1);
            }
            // 退職した人の名前のまま・担当が空の取引 (D193): 退職した人の分の件数
            if let Some(kind) = r.prop(super::read::ORPHAN_KIND) {
                let retired = e.5.get_or_insert(0);
                if kind == super::read::ORPHAN_RETIRED {
                    *retired += r.weight.unwrap_or(1);
                }
            }
            if let Some(by_retired) = left_by {
                let n = if by_retired { r.weight.unwrap_or(1) } else { 0 };
                *e.5.get_or_insert(0) += n;
            }
            // かける前に確かめることのある取引 (「再契約の先」の一覧と同じ注意。D150・D152)
            if r.prop(WINBACK_NOTES).is_some_and(|n| !n.trim().is_empty()) {
                e.4 += r.weight.unwrap_or(1);
            }
            if start < e.1 {
                e.1 = start;
            }
            if visible < e.2 {
                e.2 = visible;
            }
            continue;
        }
        let key = format!(
            "{}:{}:{}{}",
            rule.rule.id,
            r.id,
            key_start.timestamp(),
            r.key_suffix
        );
        let done_day = rule
            .rule
            .done_per_date
            .as_deref()
            .and_then(|p| day_of(r, p));
        // 別の日の分を済みにしたことがあるか (今の日の分だけを済みにした行の期限は変えない)
        let again = done_day.is_some_and(|d| {
            let d = d.to_string();
            (done_dates.get(key.as_str())).is_some_and(|days| days.iter().any(|x| *x != d))
        });
        let key = match done_day {
            Some(d) => format!("{key}{DONE_ON}{d}"),
            None => key,
        };
        let key = match r.prop(MTG_HELD).filter(|_| rule.rule.mtg_held.is_some()) {
            Some(day) => format!("{key}{HELD_ON}{day}"),
            None => key,
        };
        if ctx.done.contains(&key) {
            continue;
        }
        let base = Base {
            key,
            object_id: r.id.clone(),
            title: record_title(rule, r),
            start,
            visible,
            count: None,
        };
        let mut t = make_task(rule, base, Some(r), ctx);
        // 「済み」でしか消えない行の古い分: 種類の名前だけを分ける (画面が 1 行にたたむ。D252)。
        // 期限は残す: 同じ取引の新しい分がこの行に入ることがあり、外すと期限切れの件数と朝の知らせから落ちる
        if rule
            .old_row_before(today, ctx.default_lookback_days)
            .is_some_and(|b| start_day < b)
        {
            t.junction_label = format!("{}{}", t.junction_label, super::rules::OLD_LABEL);
        }
        // 済みにした後で日を決め直した行: 元の期限 (アポの日から数える) のままだと、出たとたんに期限切れになる
        if let Some(due) = done_day.filter(|_| again).map(|d| ctx.cal.sub(d, 1)) {
            if t.due_on < due.to_string() {
                t.due_on = due.to_string();
                t.overdue_days = ctx.cal.between(due, today);
            }
        }
        // 済みにしたのに条件に合ったままの行: 日がたったら、期限をその日にしてもう一度出す (番号は同じ)
        // 「済み」を押せない行 (担当の付け直しなど) は、印があっても出ているので、出し直しにしない
        let done_at = (ctx.marked.get(&t.key).copied()).filter(|_| t.can_mark_done);
        if let Some((at, day)) =
            done_at.and_then(|at| Some((at, redo_day(rule, &t.key, r, at, ctx.cal)?)))
        {
            if today >= day {
                t.title = format!("{}（{REDO_NOTE}）", t.title);
                if t.due_on < day.to_string() {
                    t.due_on = day.to_string();
                    t.overdue_days = ctx.cal.between(day, today);
                }
                out.redo.push((t.key.clone(), at));
            }
        }
        out.tasks.push(t);
    }
    // 同じ担当 (取り込み) の前から残っている分の件数 (どちらの行にも添える)
    let mut carried_of: HashMap<String, u32> = HashMap::new();
    for ((group, carried), (n, ..)) in &groups {
        if *carried {
            *carried_of.entry(group.clone()).or_default() += n;
        }
    }
    for ((group, carried), (n, start, visible, sample, noted, orphans)) in groups {
        let carried_n = carried_of.get(&group).copied().unwrap_or(0);
        let (key, title) = match rule.rule.aggregate {
            Some(Aggregate::Total | Aggregate::CountTotal) => (
                match monthly {
                    Some(m) => format!(
                        "{}:owner:{TOTAL_KEY}{MONTH_ON}{}",
                        rule.rule.id,
                        m.format("%Y-%m")
                    ),
                    None => format!("{}:owner:{TOTAL_KEY}", rule.rule.id),
                },
                "全員の分".to_string(),
            ),
            Some(Aggregate::Owner | Aggregate::OwnerRows | Aggregate::Holding) => {
                let name = ctx
                    .owners
                    .get(&group)
                    .map(|o| o.name.clone())
                    .filter(|n| !n.trim().is_empty());
                let title = match (group.is_empty(), name) {
                    (true, _) if orphans.is_some() => {
                        "退職した人の名前のまま・担当が空の取引".to_string()
                    }
                    (true, _) => "担当が空の取引".to_string(),
                    (false, Some(n)) => format!("{n} さんの担当分"),
                    (false, None) => format!("担当者 {group} の担当分"),
                };
                let id = if group.is_empty() {
                    "none"
                } else {
                    group.as_str()
                };
                (format!("{}:owner:{id}", rule.rule.id), title)
            }
            _ => {
                let title = if group.is_empty() {
                    "取り込み名の無い取り込み".to_string()
                } else {
                    group.clone()
                };
                (
                    format!("{}:import:{}", rule.rule.id, short_hash(&group)),
                    title,
                )
            }
        };
        // 動かし始める前から残っていた分は別の行 (同じ担当でも、新しい分と混ぜない)
        let key = if carried {
            format!("{key}{CARRIED_SUFFIX}")
        } else {
            key
        };
        let base = Base {
            key,
            object_id: String::new(),
            title,
            start,
            visible,
            count: Some(n),
        };
        let mut t = make_task(rule, base, Some(sample), ctx);
        t.carried_count = Some(carried_n);
        // 「前から残っている分」は期限を付けない (期限切れに数えず、前から残っているものに入れる)
        if rule.old_of.is_some() {
            t.due_on = String::new();
            t.overdue_days = 0;
            t.carried_count = None;
        }
        if let Some(u) = unknown_of.get(&carried).filter(|u| **u > 0) {
            t.action = format!(
                "{}（{UNKNOWN_NEXT_NOTE}が {u} 件あり、この件数に入れています）",
                t.action
            );
        }
        let left_out = sample.prop(super::read::STALE_LEFT_OUT);
        if let Some(note) = left_out.and_then(|n| stale_note(rule, n.parse().ok()?)) {
            t.action = format!("{}（{note}）", t.action);
        }
        if noted > 0 {
            t.action = format!(
                "{}（うち {noted} 件は、かける前に確かめることがあります。行を開くと理由が出ます）",
                t.action
            );
        }
        // 人の名前は出さず、件数だけ (D193)。架電一覧の「担当なし」には担当が空の分だけが出る
        if let Some(retired) = orphans {
            // 行を開くと (「取引を並べる」)、退職した人の分も担当が空の分も並ぶ
            t.action = format!(
                "{INSTEAD_ACTION}（退職した人の名前のまま {retired} 件・担当が空 {} 件。{}）",
                n.saturating_sub(retired),
                counted_stops(&rule.rule),
            );
            t.app_url = Some(super::links::row_url(&t.key));
            if !t.junction_label.ends_with(INSTEAD_LABEL) {
                t.junction_label = format!("{}{INSTEAD_LABEL}", t.junction_label);
            }
            t.has_draft = false;
            t.can_mark_done = false;
        }
        out.tasks.push(t);
    }
    out
}

/// 暦の決まりの、今日までで一番新しい回
/// 暦の決まりの「やること」。担当がユニット長の決まりは、確かめたユニット長のいるユニットごとに 1 つ
fn calendar_tasks(rule: &ResolvedRule, ctx: &DetectCtx) -> Vec<FlowTask> {
    let Some(occ) = occurrence(rule, ctx) else {
        return vec![];
    };
    let day = occ.format("%Y-%m-%d");
    let task = |unit: &str| {
        let (key, title) = if unit.is_empty() {
            (format!("{}:cal:{day}", rule.rule.id), String::new())
        } else {
            (
                format!("{}:cal:{unit}:{day}", rule.rule.id),
                format!(" {unit}"),
            )
        };
        if ctx.done.contains(&key) {
            return None;
        }
        let base = Base {
            key,
            object_id: String::new(),
            title: format!("{}{title}（{}）", rule.rule.label, occ.format("%m/%d")),
            start: midnight(occ),
            visible: occ,
            count: None,
        };
        Some(make_task(rule, base, None, ctx))
    };
    if !rule.rule.for_unit_leads() {
        return task("").into_iter().collect();
    }
    let leads: Vec<(&str, &str)> = (ctx.roles.iter())
        .filter_map(|(key, email)| Some((unit_of_lead(key)?, email.trim())))
        .filter(|(_, email)| !email.is_empty())
        .collect();
    if leads.is_empty() && rule.rule.one_team_until_leads {
        return task(PROVISIONAL_UNIT).into_iter().collect();
    }
    leads
        .into_iter()
        .filter_map(|(unit, email)| {
            Some(FlowTask {
                assignee_email: Some(email.to_string()),
                assignee_name: Some(UNIT_LEAD.to_string()),
                assignee_missing: false,
                assignee_source: AssigneeSource::Confirmed,
                ..task(unit)?
            })
        })
        .collect()
}

/// ユニットごとの「やること」の key から、ユニットの名前を読む
pub fn unit_of_key<'a>(junction: &str, key: &'a str) -> Option<&'a str> {
    let rest = key.strip_prefix(junction)?;
    let rest = (rest.strip_prefix(":cal:")).or_else(|| rest.strip_prefix(":unit:"))?;
    rest.rsplit_once(':').map(|(unit, _)| unit)
}

/// 暦の決まりの、今日までで一番新しい回の日
fn occurrence(rule: &ResolvedRule, ctx: &DetectCtx) -> Option<NaiveDate> {
    let today = ctx.today();
    Some(match rule.rule.calendar.as_ref()? {
        CalendarSpec::MonthlyBusinessDay(n) => {
            let this = ctx.cal.nth_of_month(today.year(), today.month(), *n);
            match this {
                Some(d) if d <= today => d,
                _ => {
                    let (y, m) = prev_month(today.year(), today.month());
                    ctx.cal.nth_of_month(y, m, *n)?
                }
            }
        }
        CalendarSpec::BeforeMonthEnd(n) => {
            let of = |y: i32, m: u32| ctx.cal.before_month_end(y, m, *n);
            match of(today.year(), today.month())? {
                d if d <= today => d,
                _ => {
                    let (y, m) = prev_month(today.year(), today.month());
                    of(y, m)?
                }
            }
        }
        CalendarSpec::MonthlyLastBusinessDay => {
            let first = today.with_day(1)?;
            let this = ctx.cal.month_end_from(first);
            if this <= today {
                this
            } else {
                let (y, m) = prev_month(today.year(), today.month());
                ctx.cal.month_end_from(NaiveDate::from_ymd_opt(y, m, 1)?)
            }
        }
        // 前の営業日の回は残さない (毎日、新しい 1 行)
        CalendarSpec::EveryBusinessDay => ctx.cal.is_business_day(today).then_some(today)?,
        CalendarSpec::Weekly(w) => {
            let wd: Weekday = parse_weekday(w)?;
            let back = (7 + today.weekday().num_days_from_monday() as i64
                - wd.num_days_from_monday() as i64)
                % 7;
            let d = ctx.cal.on_or_after(today - Duration::days(back));
            if d <= today {
                d
            } else {
                ctx.cal.on_or_after(today - Duration::days(back + 7))
            }
        }
    })
}

/// 画面に出す順: 期限を過ぎた日数の多い順 → 期限の早い順 → つなぎ目 → key
pub fn sort_tasks(tasks: &mut [FlowTask]) {
    tasks.sort_by(|a, b| {
        b.overdue_days
            .cmp(&a.overdue_days)
            .then_with(|| a.due_on.cmp(&b.due_on))
            .then_with(|| a.junction.cmp(&b.junction))
            .then_with(|| a.key.cmp(&b.key))
    });
}

/// 名指しした預かり役の担当者 ID と、担当者の一覧に見つからない人の数 (D287)。
/// 退職した人も見つかったうちに入れる (その人の取引は担当の付け直しに出る)
pub(super) fn named_holders(
    roles: &BTreeMap<String, String>,
    owners: &HashMap<String, OwnerInfo>,
) -> (HashSet<String>, usize) {
    let named = super::rules::people_of_role(roles, super::rules::HOLDER);
    let mut ids = HashSet::new();
    let mut missing = 0;
    for email in named {
        let before = ids.len();
        ids.extend(
            (owners.iter())
                .filter(|(_, o)| o.email.trim().eq_ignore_ascii_case(&email))
                .map(|(id, _)| id.clone()),
        );
        missing += usize::from(ids.len() == before);
    }
    (ids, missing)
}

/// 預かり役を使えないとき・一部が見つからないときに、画面に出す文 (`unread`: 確かめた役割を読めていない)
pub(super) fn holders_note(rule: &ResolvedRule, ctx: &DetectCtx, unread: bool) -> Option<String> {
    let spec = rule.rule.holding.as_ref()?;
    // 担当者の一覧を読めていない間は、見つからないとは言えない (件数もまだ出ていない)
    if ctx.owners.is_empty() {
        return None;
    }
    let (ids, missing) = named_holders(ctx.roles, ctx.owners);
    let label = &rule.rule.label;
    if !ids.is_empty() {
        return (missing > 0).then(|| {
            format!("「{label}」: 預かり役のうち {missing} 人が HubSpot の担当者に見つかりません（役割の画面で確かめてください）")
        });
    }
    let why = match (missing > 0, unread) {
        (true, _) => "選んだ預かり役が HubSpot の担当者に見つかりません",
        (false, true) => "預かり役をまだ読めていません",
        (false, false) => "預かり役が選ばれていません（役割の画面で選べます）",
    };
    Some(format!(
        "「{label}」: {why}。それまでは、まだ架電していない取引を {} 件以上持つ人を、仮に配る前の預かりと見ています",
        spec.threshold
    ))
}

/// 配る前の預かり (`aggregate: "holding"`): `holding.from` の担当ごとの件数の行のうち、
/// 預かり役の人の行を外し、その人ごとに 1 行ずつこの決まりの「やること」にする。
/// 同じ人の新しい分と前から残っている分 (`:before`) は、それぞれの行を移す。
/// 預かり役を 1 人も使えない間だけ、件数 (2 つの合計) が `holding.threshold` 以上の人を仮に預かりと見る。
/// 選ぶ前に架電の件数が急に膨らんだり、預かりが黙って 0 件になったりしないようにするため (D287)
pub fn apply_holding(rule: &ResolvedRule, tasks: &mut Vec<FlowTask>, ctx: &DetectCtx) {
    let Some(spec) = rule.rule.holding.as_ref() else {
        return;
    };
    let prefix = format!("{}:owner:", spec.from);
    let owner_of = |t: &FlowTask| -> Option<(String, bool)> {
        if t.junction != spec.from {
            return None;
        }
        let rest = t.key.strip_prefix(&prefix)?;
        Some(match rest.strip_suffix(CARRIED_SUFFIX) {
            Some(id) => (id.to_string(), true),
            None => (rest.to_string(), false),
        })
    };
    let mut total: HashMap<String, u32> = HashMap::new();
    for t in tasks.iter() {
        if let Some((id, _)) = owner_of(t) {
            *total.entry(id).or_default() += t.count.unwrap_or(0);
        }
    }
    let (named, _) = named_holders(ctx.roles, ctx.owners);
    let holders: HashSet<String> = total
        .into_iter()
        .filter(|(id, n)| {
            // 担当が空の行は預かりにしない
            if id == "none" {
                return false;
            }
            if named.is_empty() {
                *n >= spec.threshold
            } else {
                named.contains(id)
            }
        })
        .map(|(id, _)| id)
        .collect();
    if holders.is_empty() {
        return;
    }
    let mut moved = Vec::new();
    tasks.retain(|t| match owner_of(t) {
        Some((id, carried)) if holders.contains(&id) => {
            let start = DateTime::parse_from_rfc3339(&t.started_at)
                .map(|d| d.with_timezone(&jst()))
                .unwrap_or(ctx.now);
            // 架電の期限を過ぎた日から、配る期限を数える
            let visible = NaiveDate::parse_from_str(&t.due_on, "%Y-%m-%d").unwrap_or(ctx.today());
            let key = format!(
                "{}:holding:{id}{}",
                rule.rule.id,
                if carried { CARRIED_SUFFIX } else { "" }
            );
            if !ctx.done.contains(&key) {
                let base = Base {
                    key,
                    object_id: String::new(),
                    title: t.title.clone(),
                    start,
                    visible,
                    count: t.count,
                };
                let mut h = make_task(rule, base, None, ctx);
                h.carried_count = t.carried_count;
                // 預かっている人の、配る前の取引の一覧 (件数をもらう行と同じ)
                h.app_url = t.app_url.clone();
                moved.push(h);
            }
            false
        }
        _ => true,
    });
    tasks.extend(moved);
}
