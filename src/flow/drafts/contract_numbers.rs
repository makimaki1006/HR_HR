//! 応募・採用・費用の数え方と、議事の文の伏せ方。
//! 2-11（定期の報告書）と 2-12（継続の提案）が共有する部品。
//!
//! 案件管理と同じ出どころ・同じ数え方を使い、**新しい数は作らない**。
//! - 応募: 取引に付いた求人票 (`0-420`) に結び付いた応募 (`0-421`)。数える日は応募日 (`yingmuri`)、
//!   読めなければ作成日 (`hs_createdate`) の日本時間の日。同じ求人への同じ人の 2 件目以降は数えない。
//!   複数の求人に結び付いた応募は 1 回だけ数える（案件一覧と同じ）。
//! - 面接・採用: 取引の項目 `mensetu`・`syoudaku`（案件に手入力した累計。**期間の数ではない**）。
//! - 費用・表示回数・クリック数: 求人票の週ごとの実績 (`indeed_weekly_perf` / `airwork_weekly_perf`)。
//!
//! ## 決まり
//! - **0 件と「読めなかった」を必ず分ける**。読めていない範囲は `unread` に人へ見せる文で残す。
//! - 期間にすっぽり入らない週は足さない（どちらの期間の数か分けられないため。案件管理と同じ）。
//! - 費用を記録していない求人・媒体は合計に入れず、入れなかったことを書く。
//! - 応募者の名前・電話・メール・生年月日は、同じ人を見分けるために**この部品の中だけで**使い、
//!   下書きにもログにも出さない。
//!
//! ## 案件管理と同じにした所（`handlers/job_copy_live` の `deal_summary`・`todo_signals`・`deal_board`）
//! 応募日の決め方・同じ人の見分け方・求人をまたぐ応募の 1 回だけ数え方・
//! 「応募日が分からない応募が 1 件でもあれば数えない」・週ごとの実績の読み方。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate};
use serde_json::Value;

use super::{DraftCtx, DraftError};
use crate::hubspot::HubSpotRecord;

/// 案件管理と同じ上限。これを超える求人票は読まない（黙って切らない）。
pub const MAX_LISTINGS: usize = 3000;
/// 応募の上限。超えたら読まない（黙って切らない）。
pub const MAX_APPLICANTS: usize = 5000;

const DEAL_PROPS: &[&str] = &[
    "dealname",
    "amount",
    "contract_start_date",
    "contract_expiration_date",
    "mensetu",
    "syoudaku",
    "teian",
    "consultant",
    "customer_sheet_url",
    "teiki_mtg_houkoku_data",
];
const LISTING_PROPS: &[&str] = &[
    "hs_name",
    "id_hrhakkaa",
    "id_airwork",
    "id_reclogi",
    "reclogi_moto_hr_kyuujin_id",
    "kyuujin_status",
    "indeed_weekly_perf",
    "airwork_weekly_perf",
];
/// 応募日（`yingmuri`、無ければ作成日）と、同じ人を見分けるための項目。
/// 見分けるための項目は**この部品の中だけで使い、外に出さない**。
const APPLICANT_PROPS: &[&str] = &[
    "yingmuri",
    "hs_createdate",
    "ouboshashimei",
    "denwabangou",
    "meeruadoresu",
    "seinengappi",
];
/// 週ごとの実績の JSON の上限（案件管理と同じ）。
const PERF_MAX_BYTES: usize = 200_000;

fn value<'a>(record: &'a HubSpotRecord, key: &str) -> Option<&'a str> {
    record
        .properties
        .get(key)
        .and_then(|v| v.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn number(record: &HubSpotRecord, key: &str) -> Option<f64> {
    value(record, key)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

fn day(record: &HubSpotRecord, key: &str) -> Option<NaiveDate> {
    value(record, key).and_then(jst_day)
}

/// 応募日として数える日。`YYYY-MM-DD` か日時（日本時間の日）。
fn jst_day(value: &str) -> Option<NaiveDate> {
    let value = value.trim();
    if let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        return Some(date);
    }
    let jst = FixedOffset::east_opt(9 * 3600)?;
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.with_timezone(&jst).date_naive())
}

/// 応募を数える日。応募日 (`yingmuri`) があればそれ、無ければ作成日（HubSpot は実の応募日の 0〜2 日後に作る）。
fn application_day(record: &HubSpotRecord) -> Option<NaiveDate> {
    if let Some(day) = value(record, "yingmuri").and_then(jst_day) {
        return Some(day);
    }
    let created = value(record, "hs_createdate")?;
    jst_day(created).or_else(|| {
        let at = DateTime::<chrono::Utc>::from_timestamp_millis(created.parse::<i64>().ok()?)?;
        Some(
            at.with_timezone(&FixedOffset::east_opt(9 * 3600)?)
                .date_naive(),
        )
    })
}

// ---------------------------------------------------------------------------
// 同じ人を見分ける（案件管理と同じ）
// ---------------------------------------------------------------------------

fn placeholder_phone(digits: &str) -> bool {
    let tail = &digits[digits.len() - 9..];
    let same = tail.chars().all(|c| Some(c) == tail.chars().next());
    let sequence = [
        "123456789",
        "1234567890",
        "0123456789",
        "987654321",
        "9876543210",
        "0987654321",
    ]
    .contains(&digits);
    same || sequence
}

fn placeholder_mail(mail: &str) -> bool {
    let Some((local, domain)) = mail.split_once('@') else {
        return true;
    };
    let same = local.chars().all(|c| Some(c) == local.chars().next());
    same || [
        "none", "no", "test", "dummy", "sample", "nomail", "noemail", "xxx", "x",
    ]
    .contains(&local)
        || domain.starts_with("example.")
        || ["example", "test", "invalid", "localhost"].contains(&domain)
}

/// 同じ人かを比べる鍵。電話は下 9 桁、メールは小文字、氏名と生年月日の組。
/// 氏名だけ・生年月日だけでは同じ人にしない（同姓同名・同じ誕生日の別人がいるため）。
fn identity_keys(record: &HubSpotRecord) -> Vec<String> {
    let mut keys = vec![];
    if let Some(phone) = value(record, "denwabangou") {
        let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
        if digits.len() >= 9 && !placeholder_phone(&digits) {
            keys.push(format!("tel:{}", &digits[digits.len() - 9..]));
        }
    }
    if let Some(mail) = value(record, "meeruadoresu") {
        let mail = mail.to_lowercase();
        if mail.contains('@') && !placeholder_mail(&mail) {
            keys.push(format!("mail:{mail}"));
        }
    }
    let name = value(record, "ouboshashimei")
        .map(|n| n.chars().filter(|c| !c.is_whitespace()).collect::<String>());
    let birth = value(record, "seinengappi").and_then(|b| {
        jst_day(b).or_else(|| {
            b.get(..10)
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        })
    });
    if let (Some(name), Some(birth)) = (name.filter(|n| !n.is_empty()), birth) {
        keys.push(format!("person:{name}:{birth}"));
    }
    keys
}

/// 1 つの求人の中で、同じ人の 2 件目以降を除いて残す応募の ID。
/// 残す 1 件は、応募日の最も早いもの（同じ日は作成時刻、次に ID の順。日付の分からない応募は後）。
fn kept_application_ids(rows: &[&HubSpotRecord]) -> BTreeSet<String> {
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut parent: Vec<usize> = (0..rows.len()).collect();
    let mut owner_of_key: BTreeMap<String, usize> = BTreeMap::new();
    for (i, record) in rows.iter().enumerate() {
        for key in identity_keys(record) {
            match owner_of_key.get(&key) {
                Some(&j) => {
                    let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                    parent[a] = b;
                }
                None => {
                    owner_of_key.insert(key, i);
                }
            }
        }
    }
    let order = |record: &HubSpotRecord| {
        let day = application_day(record);
        (
            day.is_none(),
            day,
            value(record, "hs_createdate").map(str::to_owned),
            record.id.clone(),
        )
    };
    let mut keep: BTreeMap<usize, usize> = BTreeMap::new();
    for i in 0..rows.len() {
        let group = root(&mut parent, i);
        let best = keep.entry(group).or_insert(i);
        if order(rows[i]) < order(rows[*best]) {
            *best = i;
        }
    }
    (0..rows.len())
        .map(|i| rows[keep[&root(&mut parent, i)]].id.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// 週ごとの実績（案件管理と同じ読み方）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Media {
    Hrh,
    Airwork,
    Reclogi,
    Unknown,
}

impl Media {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hrh => "HRハッカー",
            Self::Airwork => "AirWork",
            Self::Reclogi => "リクロジ",
            Self::Unknown => "媒体が分からない求人",
        }
    }

    fn of(record: &HubSpotRecord) -> Self {
        let hrh = value(record, "id_hrhakkaa").is_some();
        let aw = value(record, "id_airwork").is_some();
        let reclogi = value(record, "id_reclogi").is_some();
        let pending_reclogi = !reclogi
            && value(record, "reclogi_moto_hr_kyuujin_id").is_some()
            && value(record, "kyuujin_status") == Some("公開前");
        match (hrh, aw, reclogi) {
            (true, false, false) => Self::Hrh,
            (false, true, false) => Self::Airwork,
            (false, false, true) => Self::Reclogi,
            (false, false, false) if pending_reclogi => Self::Reclogi,
            _ => Self::Unknown,
        }
    }
}

/// 週ごとの実績 1 行。分からない数は `None`（0 とは区別する）。
#[derive(Debug, Clone, PartialEq)]
pub struct Week {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub impressions: Option<i64>,
    pub clicks: Option<i64>,
    pub cost_yen: Option<f64>,
}

/// 求人票の週ごとの実績。読めた行と、読めなかった行の数。
#[derive(Debug, Clone, PartialEq)]
pub struct Weeks {
    pub rows: Vec<Week>,
    /// 日付や数が壊れていて読まなかった週の数。
    pub broken: usize,
}

/// 週ごとの実績の数。壊れた値・無い値は `None`（0 とは区別する。案件管理と同じ）。
fn perf_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite() && *v >= 0.0),
        _ => None,
    }
}

/// 週の始まり・終わりは `YYYY-MM-DD` だけ（案件管理と同じ）。
fn perf_day(value: Option<&Value>) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value?.as_str()?, "%Y-%m-%d").ok()
}

fn perf_week(raw: &Value) -> Option<Week> {
    let start = perf_day(raw.get("period_start"))?;
    let end = perf_day(raw.get("period_end"))?;
    if start > end {
        return None;
    }
    // 上の数は、壊れた項目だけ null にして行（課金）は残す（案件管理と同じ）。
    let impressions = perf_number(raw.get("impressions")).map(|v| v as i64);
    let mut clicks = perf_number(raw.get("clicks")).map(|v| v as i64);
    if let (Some(i), Some(c)) = (impressions, clicks) {
        if c > i {
            clicks = None;
        }
    }
    Some(Week {
        start,
        end,
        impressions,
        clicks,
        cost_yen: perf_number(raw.get("cost_yen")),
    })
}

/// 週ごとの実績の JSON を読む。形が合わない・全部の行が壊れているときは `None`。
fn weekly_perf(record: &HubSpotRecord, property: &str, source: &str) -> Option<Weeks> {
    let raw = value(record, property)?;
    if raw.len() > PERF_MAX_BYTES {
        return None;
    }
    let parsed: Value = serde_json::from_str(raw).ok()?;
    if !matches!(
        parsed.get("schema_version").and_then(Value::as_u64),
        Some(1 | 2)
    ) || parsed.get("source").and_then(Value::as_str) != Some(source)
        || !parsed.get("rows").is_some_and(Value::is_array)
    {
        return None;
    }
    // 媒体の求人番号が記録と合うときだけ使う（AirWork は求人票の番号と一致すること）。
    if let Some(job_id) = parsed.get("job_id").and_then(Value::as_str) {
        let own = match source {
            "airwork" => value(record, "id_airwork"),
            _ => value(record, "id_hrhakkaa"),
        };
        if Some(job_id) != own {
            return None;
        }
    }
    let mut rows = Vec::new();
    let mut broken = 0;
    for raw_row in parsed["rows"].as_array()? {
        match perf_week(raw_row) {
            Some(week) => rows.push(week),
            None => broken += 1,
        }
    }
    (!rows.is_empty()).then_some(Weeks { rows, broken })
}

// ---------------------------------------------------------------------------
// 読んだ結果
// ---------------------------------------------------------------------------

/// 求人票 1 件。
#[derive(Debug, Clone)]
pub struct ListingFacts {
    pub id: String,
    pub media: Media,
    pub title: Option<String>,
    /// 週ごとの実績。記録が無い・読めなければ `None`。
    pub weeks: Option<Weeks>,
}

/// 取引 1 件と、それに付いた求人票・応募。
#[derive(Debug, Clone)]
pub struct DealFacts {
    pub id: String,
    pub name: Option<String>,
    pub amount: Option<f64>,
    pub contract_start: Option<NaiveDate>,
    pub contract_end: Option<NaiveDate>,
    /// 取引の項目（案件に手入力した累計）。
    pub interviews: Option<f64>,
    pub hires: Option<f64>,
    /// 報告書の下書きの今の値（`teiki_mtg_houkoku_data`）。
    pub saved_report: Option<String>,
    pub listings: Vec<ListingFacts>,
    /// 応募 ID → 数える日。`None` は「応募日が読めなかった」。
    pub applications: BTreeMap<String, Option<NaiveDate>>,
    /// 取引で値が入っていない項目（読めなかったのとは区別する）。
    pub blank: BTreeSet<&'static str>,
    /// 読めなかった範囲（人に見せる文）。空なら全部読めた。
    pub unread: Vec<String>,
}

impl DealFacts {
    /// 求人票も応募も全部読めたか。
    pub fn complete(&self) -> bool {
        self.unread.is_empty()
    }

    /// 取引の項目の値が無いときに出す文。空なのか、値はあるが読めないのかを分ける。
    pub fn missing_text(&self, property: &str) -> &'static str {
        if self.blank.contains(property) {
            "入っていません"
        } else {
            "読めませんでした"
        }
    }

    /// 求人票の数。
    pub fn listing_count(&self) -> usize {
        self.listings.len()
    }

    /// 期間内の応募数。0 件と「読めなかった」を必ず分ける。
    ///
    /// 案件一覧と同じで、求人票が付いていない・応募日が分からない応募が 1 件でもあれば数えない
    /// （一部だけを全体として出さない）。
    pub fn applications_between(&self, from: NaiveDate, to: NaiveDate) -> Count {
        if !self.complete() {
            return Count::unread("求人票と応募の一部が読めなかったため");
        }
        if self.listings.is_empty() {
            return Count::unread("案件に求人票が付いていないため");
        }
        let unknown = self.applications.values().filter(|d| d.is_none()).count();
        if unknown > 0 {
            return Count::unread(format!(
                "応募日が分からない応募が {unknown} 件あるため（一部だけを数えない）"
            ));
        }
        Count::value(
            self.applications
                .values()
                .filter(|d| d.is_some_and(|d| d >= from && d <= to))
                .count() as i64,
        )
    }

    /// 媒体ごとの費用。期間にすっぽり入る週だけを足す。
    /// `today` より前に終わった週だけを「記録があるはずの週」に数え、記録のある週の数と並べる。
    /// 週は**媒体ごと**に数える（ほかの媒体に記録のある週で、記録の無い週を隠さない）。
    pub fn cost_between(&self, from: NaiveDate, to: NaiveDate, today: NaiveDate) -> Cost {
        let mut by_media: BTreeMap<Media, CostLine> = BTreeMap::new();
        // 媒体ごとの、記録のある週（週の始まり）
        let mut recorded: BTreeMap<Media, BTreeSet<NaiveDate>> = BTreeMap::new();
        for listing in &self.listings {
            let line = by_media.entry(listing.media).or_insert_with(|| CostLine {
                media: listing.media,
                listings: 0,
                counted: 0,
                yen: Some(0),
                why: Vec::new(),
                weeks_recorded: 0,
                weeks_expected: 0,
                weeks_missing: 0,
                broken_weeks: 0,
            });
            line.listings += 1;
            match listing.weeks.as_ref() {
                None => {
                    line.why
                        .push("週ごとの実績の記録が無いか読めなかった".to_string());
                }
                Some(weeks) => {
                    line.broken_weeks += weeks.broken;
                    let inside: Vec<&Week> = weeks
                        .rows
                        .iter()
                        .filter(|w| w.start >= from && w.end <= to)
                        .collect();
                    if inside.is_empty() {
                        line.why.push("期間に入る週の記録が無い".to_string());
                        continue;
                    }
                    if inside.iter().any(|w| w.cost_yen.is_none()) {
                        line.why.push("費用を記録していない週がある".to_string());
                        continue;
                    }
                    let yen: f64 = inside.iter().filter_map(|w| w.cost_yen).sum();
                    if let Some(total) = line.yen.as_mut() {
                        *total += yen as i64;
                    }
                    line.counted += 1;
                    recorded
                        .entry(listing.media)
                        .or_default()
                        .extend(inside.iter().map(|w| w.start));
                }
            }
        }
        let mut lines: Vec<CostLine> = by_media.into_values().collect();
        for line in lines.iter_mut() {
            // 1 件も足せていない媒体は「0 円」ではなく「読めなかった」にする。
            if line.counted == 0 {
                line.yen = None;
            }
            line.why.dedup();
            let expected = self.expected_weeks(line.media, from, to, today);
            let have = recorded.remove(&line.media).unwrap_or_default();
            line.weeks_recorded = have.len();
            line.weeks_expected = expected.len();
            line.weeks_missing = expected.difference(&have).count();
        }
        // 費用を読めた求人が 1 件も無いときは、合計を 0 円と出さない。
        let total = lines
            .iter()
            .any(|l| l.counted > 0)
            .then(|| lines.iter().filter_map(|l| l.yen).sum::<i64>());
        let mut notes = vec![
            "合計は、費用を読めた求人だけを足したものです（費用を記録していない求人・媒体は入れていません）"
                .to_string(),
            "期間をまたぐ週は、どちらの期間の数か分けられないため入れていません".to_string(),
        ];
        if total.is_none() {
            notes.push("費用を読めた求人が無いため、合計は出せません".to_string());
        }
        Cost {
            total,
            lines,
            notes,
        }
    }

    /// 媒体の、記録があるはずの週（週の始まり）: 期間にすっぽり入り、今日より前に終わった週。
    /// 週の始まりの曜日はその媒体の記録に合わせる（いちばん多い曜日。記録が無ければ月曜）。
    fn expected_weeks(
        &self,
        media: Media,
        from: NaiveDate,
        to: NaiveDate,
        today: NaiveDate,
    ) -> BTreeSet<NaiveDate> {
        let mut by_weekday = [0usize; 7];
        for listing in self.listings.iter().filter(|l| l.media == media) {
            for w in listing.weeks.iter().flat_map(|weeks| weeks.rows.iter()) {
                by_weekday[w.start.weekday().num_days_from_monday() as usize] += 1;
            }
        }
        let anchor = (0..7usize)
            .max_by_key(|&d| (by_weekday[d], std::cmp::Reverse(d)))
            .unwrap_or(0) as u64;
        let last = to.min(today - chrono::Days::new(1));
        let mut start = week_start(from) + chrono::Days::new(anchor);
        while start < from {
            start = start + chrono::Days::new(7);
        }
        let mut out = BTreeSet::new();
        while start + chrono::Days::new(6) <= last {
            out.insert(start);
            start = start + chrono::Days::new(7);
        }
        out
    }

    /// 媒体ごとの表示回数・クリック数（報告書の数字の表と同じ数え方）。
    /// 期間にすっぽり入る週だけを足し、数が空の週・週の欠けがあればその求人は入れない。
    pub fn perf_between(&self, from: NaiveDate, to: NaiveDate) -> Vec<PerfLine> {
        let mut by_media: BTreeMap<Media, PerfLine> = BTreeMap::new();
        for listing in &self.listings {
            let line = by_media.entry(listing.media).or_insert_with(|| PerfLine {
                media: listing.media,
                listings: 0,
                counted: 0,
                impressions: Some(0),
                clicks: Some(0),
                from: None,
                to: None,
                why: Vec::new(),
            });
            line.listings += 1;
            match listing.weeks.as_ref() {
                None => line
                    .why
                    .push("週ごとの実績の記録が無いか読めなかった".to_string()),
                Some(weeks) => match perf_sum(&weeks.rows, from, to) {
                    None => line
                        .why
                        .push("期間に入る週の数の一部が読めない".to_string()),
                    Some((impressions, clicks, first, last)) => {
                        if let (Some(i), Some(c)) =
                            (line.impressions.as_mut(), line.clicks.as_mut())
                        {
                            *i += impressions;
                            *c += clicks;
                        }
                        line.counted += 1;
                        line.from = Some(line.from.map_or(first, |d| d.min(first)));
                        line.to = Some(line.to.map_or(last, |d| d.max(last)));
                    }
                },
            }
        }
        let mut lines: Vec<PerfLine> = by_media.into_values().collect();
        for line in lines.iter_mut() {
            // 1 件も足せていない媒体は「0 回」ではなく「読めなかった」にする。
            if line.counted == 0 {
                line.impressions = None;
                line.clicks = None;
            }
            line.why.dedup();
        }
        lines
    }
}

/// 期間にすっぽり入る週の数を足す。数が空の週・週の欠け・入る週が無いときは `None`。
fn perf_sum(
    rows: &[Week],
    from: NaiveDate,
    to: NaiveDate,
) -> Option<(i64, i64, NaiveDate, NaiveDate)> {
    let mut inside: Vec<&Week> = rows
        .iter()
        .filter(|w| w.start >= from && w.end <= to)
        .collect();
    inside.sort_by_key(|w| w.start);
    let first = inside.first()?;
    let last = inside.last()?;
    let mut impressions = 0;
    let mut clicks = 0;
    for (index, week) in inside.iter().enumerate() {
        let before = index.checked_sub(1).map(|i| inside[i]);
        if week.impressions.is_none()
            || week.clicks.is_none()
            || before.is_some_and(|b| b.end + chrono::Days::new(1) != week.start)
        {
            return None;
        }
        impressions += week.impressions?;
        clicks += week.clicks?;
    }
    Some((impressions, clicks, first.start, last.end))
}

/// 数 1 つ。`value` が `None` は「読めなかった」（0 とは区別する）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Count {
    pub value: Option<i64>,
    /// 読めなかった理由（人に見せる文）
    pub why: Option<String>,
}

impl Count {
    pub fn value(value: i64) -> Self {
        Self {
            value: Some(value),
            why: None,
        }
    }

    pub fn unread(why: impl Into<String>) -> Self {
        Self {
            value: None,
            why: Some(why.into()),
        }
    }

    /// 画面に出す文。
    pub fn text(&self, unit: &str) -> String {
        match (&self.value, &self.why) {
            (Some(v), _) => format!("{v} {unit}"),
            (None, Some(why)) => format!("読めませんでした（{why}）"),
            (None, None) => "読めませんでした".to_string(),
        }
    }
}

/// 媒体ごとの費用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostLine {
    pub media: Media,
    /// その媒体の求人の数。
    pub listings: usize,
    /// 費用を足せた求人の数。
    pub counted: usize,
    /// 足せた費用（円）。1 件も足せていなければ `None`。
    pub yen: Option<i64>,
    /// 足せなかった理由（重複は除いて使う）。
    pub why: Vec<String>,
    /// 費用の記録のある週の数（その媒体のどれかの求人に記録がある週）
    pub weeks_recorded: usize,
    /// 記録があるはずの週の数（期間にすっぽり入り、今日より前に終わった週）
    pub weeks_expected: usize,
    /// 記録があるはずなのに無い週の数
    pub weeks_missing: usize,
    /// 日付が壊れて読めなかった週の数（その週の費用は入っていない）
    pub broken_weeks: usize,
}

impl CostLine {
    /// 「記録のある ○ 週分（契約期間のうち今日までは △ 週。□ 週の記録が無い）」
    pub fn weeks_text(&self) -> String {
        let mut inside = format!("契約期間のうち今日までは {} 週", self.weeks_expected);
        if self.weeks_missing > 0 {
            inside.push_str(&format!("。{} 週の記録が無い", self.weeks_missing));
        }
        if self.broken_weeks > 0 {
            inside.push_str(&format!(
                "。日付が読めない週の記録 {} 件は入っていない",
                self.broken_weeks
            ));
        }
        format!("記録のある {} 週分（{inside}）", self.weeks_recorded)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cost {
    pub total: Option<i64>,
    pub lines: Vec<CostLine>,
    pub notes: Vec<String>,
}

impl Cost {
    /// 媒体ごとの「記録のある ○ 週分」を並べた文
    pub fn weeks_text(&self) -> String {
        self.lines
            .iter()
            .map(|l| format!("{}は{}", l.media.label(), l.weeks_text()))
            .collect::<Vec<_>>()
            .join("、")
    }

    /// どれか 1 つの媒体にでも、記録の無い週・読めない週があるか（費用は一部の週だけの額）
    pub fn has_missing_weeks(&self) -> bool {
        self.lines
            .iter()
            .any(|l| l.weeks_missing > 0 || l.broken_weeks > 0)
    }
}

/// 媒体ごとの表示回数・クリック数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfLine {
    pub media: Media,
    pub listings: usize,
    /// 足せた求人の数。
    pub counted: usize,
    pub impressions: Option<i64>,
    pub clicks: Option<i64>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub why: Vec<String>,
}

// ---------------------------------------------------------------------------
// 読む
// ---------------------------------------------------------------------------

/// 取引と、それに付いた求人票・応募を読む。**読むだけ**。
///
/// 途中で読めなかった所は `unread` に残して、読める範囲だけ返す（推測で埋めない）。
pub async fn read(ctx: &DraftCtx, deal_id: &str) -> Result<DealFacts, DraftError> {
    let hs = ctx.hubspot()?;
    let deal = hs.get_object_fresh("deals", deal_id, DEAL_PROPS).await?;
    let mut facts = DealFacts {
        id: deal.id.clone(),
        name: value(&deal, "dealname").map(str::to_owned),
        amount: number(&deal, "amount").filter(|v| *v > 0.0),
        contract_start: day(&deal, "contract_start_date"),
        contract_end: day(&deal, "contract_expiration_date"),
        interviews: number(&deal, "mensetu").filter(|v| *v >= 0.0),
        hires: number(&deal, "syoudaku").filter(|v| *v >= 0.0),
        saved_report: value(&deal, "teiki_mtg_houkoku_data").map(str::to_owned),
        listings: Vec::new(),
        applications: BTreeMap::new(),
        blank: DEAL_PROPS
            .iter()
            .copied()
            .filter(|key| value(&deal, key).is_none())
            .collect(),
        unread: Vec::new(),
    };

    let listing_ids = match hs
        .batch_association_ids_complete("deals", "0-420", &[deal_id.to_string()])
        .await
    {
        Ok(map) => map.get(deal_id).cloned().unwrap_or_default(),
        Err(_) => {
            facts
                .unread
                .push("案件に付いた求人票を読み込めませんでした".to_string());
            return Ok(facts);
        }
    };
    let mut listing_ids: Vec<String> = listing_ids.into_iter().collect();
    listing_ids.sort();
    listing_ids.dedup();
    if listing_ids.len() > MAX_LISTINGS {
        facts.unread.push(format!(
            "求人票が {} 件あるため、先頭の {MAX_LISTINGS} 件までしか読んでいません",
            listing_ids.len()
        ));
        listing_ids.truncate(MAX_LISTINGS);
    }
    if listing_ids.is_empty() {
        return Ok(facts);
    }

    let listing_records = match hs.batch_read("0-420", &listing_ids, LISTING_PROPS).await {
        Ok(records) => records,
        Err(_) => {
            facts
                .unread
                .push("求人票の内容を読み込めませんでした".to_string());
            return Ok(facts);
        }
    };
    let listings_by_id: BTreeMap<String, &HubSpotRecord> =
        listing_records.iter().map(|r| (r.id.clone(), r)).collect();
    for id in &listing_ids {
        let Some(record) = listings_by_id.get(id) else {
            facts
                .unread
                .push(format!("求人票 {id} の内容を読めませんでした"));
            continue;
        };
        let media = Media::of(record);
        let weeks = match media {
            Media::Hrh => weekly_perf(record, "indeed_weekly_perf", "hrhacker"),
            Media::Airwork => weekly_perf(record, "airwork_weekly_perf", "airwork"),
            _ => None,
        };
        facts.listings.push(ListingFacts {
            id: id.clone(),
            media,
            title: value(record, "hs_name").map(str::to_owned),
            weeks,
        });
    }

    let apps_of = match hs
        .batch_association_ids_complete("0-420", "0-421", &listing_ids)
        .await
    {
        Ok(map) => map,
        Err(_) => {
            facts
                .unread
                .push("求人に付いた応募を読み込めませんでした".to_string());
            return Ok(facts);
        }
    };
    let all_ids: BTreeSet<String> = apps_of.values().flatten().cloned().collect();
    if all_ids.len() > MAX_APPLICANTS {
        facts.unread.push(format!(
            "応募が {} 件あるため、先頭の {MAX_APPLICANTS} 件までしか読んでいません",
            all_ids.len()
        ));
    }
    let wanted: Vec<String> = all_ids.into_iter().take(MAX_APPLICANTS).collect();
    let records = match hs.batch_read("0-421", &wanted, APPLICANT_PROPS).await {
        Ok(records) => records,
        Err(_) => {
            facts
                .unread
                .push("応募の内容を読み込めませんでした".to_string());
            return Ok(facts);
        }
    };
    let by_id: BTreeMap<&str, &HubSpotRecord> =
        records.iter().map(|r| (r.id.as_str(), r)).collect();
    if by_id.len() != wanted.len() {
        facts.unread.push(format!(
            "応募 {} 件のうち {} 件しか読めませんでした",
            wanted.len(),
            by_id.len()
        ));
    }

    for listing in &listing_ids {
        let ids = apps_of.get(listing).cloned().unwrap_or_default();
        let rows: Vec<&HubSpotRecord> = ids
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).copied())
            .collect();
        if rows.len() != ids.len() {
            facts.unread.push(format!(
                "求人票 {listing} の応募 {} 件のうち {} 件しか読めませんでした",
                ids.len(),
                rows.len()
            ));
        }
        // 同じ求人への同じ人の 2 件目以降は数えない。
        let kept = kept_application_ids(&rows);
        for record in rows {
            if kept.contains(&record.id) {
                // 複数の求人に結び付いた応募は 1 回だけ数える（同じ応募なので日も同じ）。
                facts
                    .applications
                    .entry(record.id.clone())
                    .or_insert_with(|| application_day(record));
            }
        }
    }
    Ok(facts)
}

/// 月曜始まりの週の始め（報告書の既定の期間と同じ）。
pub fn week_start(date: NaiveDate) -> NaiveDate {
    let weekday = date.weekday().num_days_from_monday() as i64;
    date - chrono::Days::new(weekday as u64)
}

// ---------------------------------------------------------------------------
// MTG の記録（コンサルKPI のシート）
// ---------------------------------------------------------------------------

/// 取引の MTG の記録（録画と Zoom の開催記録）を読む。読めなかったら `Err`（理由はログ用）。
/// 既存の案件管理・コンサルKPI の読み方をそのまま使う（新しい読み方は作らない）。
pub async fn mtg_events_of(deal: &str) -> Result<Vec<Value>, String> {
    crate::handlers::cs_dashboard::routes::deal_events(&[deal.to_string()])
        .await
        .map(|map| map.get(deal).cloned().unwrap_or_default())
}

/// 期間の基準にできる MTG の記録（今日より前）。古い順。
/// 付け直しで他から移ってきた分も含める（案件の詳細・報告書の画面と同じ）。
pub fn usable_mtg_events(events: &[Value], today: NaiveDate) -> Vec<(NaiveDate, &Value)> {
    let mut rows: Vec<(NaiveDate, &Value)> = events
        .iter()
        .filter_map(|event| {
            if !matches!(event["kind"].as_str(), Some("mtg" | "zoom_mtg")) {
                return None;
            }
            let own = match event.get("attach") {
                None | Some(Value::Null) => true,
                Some(attach) => matches!(attach["state"].as_str(), Some("own" | "moved_in")),
            };
            if !own {
                return None;
            }
            let date = event["date"]
                .as_str()
                .and_then(|d| d.get(..10))
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())?;
            (date < today).then_some((date, event))
        })
        .collect();
    rows.sort_by_key(|(date, _)| *date);
    rows
}

// ---------------------------------------------------------------------------
// 議事の文の伏せ方
// ---------------------------------------------------------------------------

/// 議事・電話の要約の文は、応募者の名前や連絡先の入ることがある。**下書きに貼る前に必ず通す**。
///
/// - 名前（敬称つき・「応募者（〇〇・28歳）」のかっこの中・「候補者：〇〇」・応募の話の中の名前）と
///   会議番号・パスコードは、MTG の前の知らせと同じ伏せ方（`mask_meeting_names`、ADR-048）。
/// - そのあと、電話・メール・生年月日・敬称つきの名前を案件管理と同じ伏せ方（`mask_personal_details`）で伏せる。
/// - 長すぎる文は切って、切ったことが分かるようにする。
pub fn mask_quote(text: &str, max_chars: usize) -> String {
    // 会議番号を先に伏せる（電話番号の伏せ方が先に番号の一部を書き換えると、残りの桁が残るため）
    let masked = crate::handlers::job_copy_live::mask_meeting_names(text);
    let masked = crate::handlers::job_copy_live::applicant_reasons::mask_personal_details(&masked);
    let masked = masked.trim();
    if masked.chars().count() <= max_chars {
        return masked.to_string();
    }
    let mut out: String = masked.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(id: &str, properties: Value) -> HubSpotRecord {
        HubSpotRecord {
            id: id.to_string(),
            properties: properties
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.as_str()
                            .map(str::to_owned)
                            .or_else(|| v.as_i64().map(|n| n.to_string())),
                    )
                })
                .collect(),
            created_at: None,
            updated_at: None,
            archived: false,
        }
    }

    fn facts(listings: Vec<ListingFacts>, applications: &[(&str, Option<&str>)]) -> DealFacts {
        DealFacts {
            id: "1".into(),
            name: Some("架空の案件".into()),
            amount: Some(150_000.0),
            contract_start: Some(day_of("2026-10-01")),
            contract_end: Some(day_of("2026-12-31")),
            interviews: Some(2.0),
            hires: Some(1.0),
            saved_report: None,
            listings,
            applications: applications
                .iter()
                .map(|(id, d)| (id.to_string(), d.map(day_of)))
                .collect(),
            blank: BTreeSet::new(),
            unread: Vec::new(),
        }
    }

    fn day_of(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    fn listing(id: &str, media: Media, weeks: Option<Weeks>) -> ListingFacts {
        ListingFacts {
            id: id.to_string(),
            media,
            title: Some("架空の求人".into()),
            weeks,
        }
    }

    fn week(start: &str, end: &str, cost: Option<f64>) -> Week {
        Week {
            start: day_of(start),
            end: day_of(end),
            impressions: Some(100),
            clicks: Some(10),
            cost_yen: cost,
        }
    }

    #[test]
    fn 応募日は応募日か作成日の日本時間の日() {
        assert_eq!(
            application_day(&record("1", json!({"yingmuri": "2026-12-01"}))),
            Some(day_of("2026-12-01"))
        );
        // 応募日が空なら作成日（UTC 15:30 は日本時間では翌日）
        assert_eq!(
            application_day(&record(
                "1",
                json!({"hs_createdate": "2026-12-01T15:30:00Z"})
            )),
            Some(day_of("2026-12-02"))
        );
        // どちらも読めなければ「読めなかった」
        assert_eq!(application_day(&record("1", json!({}))), None);
    }

    #[test]
    fn 同じ人の2件目以降は数えない() {
        let rows = vec![
            record(
                "1",
                json!({"denwabangou": "090-1234-5678", "yingmuri": "2026-12-01"}),
            ),
            record(
                "2",
                json!({"denwabangou": "09012345678", "yingmuri": "2026-12-05"}),
            ),
            record(
                "3",
                json!({"denwabangou": "090-9999-8888", "yingmuri": "2026-12-06"}),
            ),
        ];
        let refs: Vec<&HubSpotRecord> = rows.iter().collect();
        assert_eq!(
            kept_application_ids(&refs),
            BTreeSet::from(["1".to_string(), "3".to_string()])
        );
    }

    #[test]
    fn 仮の電話番号と仮のメールでは同じ人にしない() {
        let rows = vec![
            record(
                "1",
                json!({"denwabangou": "090-0000-0000", "yingmuri": "2026-12-01"}),
            ),
            record(
                "2",
                json!({"denwabangou": "090-0000-0000", "yingmuri": "2026-12-02"}),
            ),
            record(
                "3",
                json!({"meeruadoresu": "test@example.com", "yingmuri": "2026-12-03"}),
            ),
            record(
                "4",
                json!({"meeruadoresu": "test@example.com", "yingmuri": "2026-12-04"}),
            ),
        ];
        let refs: Vec<&HubSpotRecord> = rows.iter().collect();
        assert_eq!(kept_application_ids(&refs).len(), 4);
    }

    #[test]
    fn 応募は0件と読めなかったを分ける() {
        let f = facts(
            vec![listing("1", Media::Hrh, None)],
            &[("a", Some("2026-12-10")), ("b", Some("2026-12-20"))],
        );
        assert_eq!(
            f.applications_between(day_of("2026-12-01"), day_of("2026-12-15")),
            Count::value(1)
        );
        // 期間の外は 0 件（読めなかったではない）
        assert_eq!(
            f.applications_between(day_of("2026-11-01"), day_of("2026-11-30")),
            Count::value(0)
        );
        // 応募日が分からない応募が 1 件でもあれば数えない
        let unknown = facts(
            vec![listing("1", Media::Hrh, None)],
            &[("a", Some("2026-12-10")), ("b", None)],
        );
        assert_eq!(
            unknown
                .applications_between(day_of("2026-12-01"), day_of("2026-12-31"))
                .value,
            None
        );
        // 求人票が付いていない
        let none = facts(vec![], &[("a", Some("2026-12-10"))]);
        assert_eq!(
            none.applications_between(day_of("2026-12-01"), day_of("2026-12-31"))
                .value,
            None
        );
        // 一部でも読めなければ数えない
        let mut partial = f.clone();
        partial.unread.push("求人票 2 が読めませんでした".into());
        assert_eq!(
            partial
                .applications_between(day_of("2026-12-01"), day_of("2026-12-31"))
                .value,
            None
        );
    }

    #[test]
    fn 費用は期間にすっぽり入る週だけを足し_読めない媒体は合計に入れない() {
        let f = facts(
            vec![
                listing(
                    "1",
                    Media::Hrh,
                    Some(Weeks {
                        rows: vec![
                            week("2026-12-01", "2026-12-07", Some(10_000.0)),
                            week("2026-12-08", "2026-12-14", Some(20_000.0)),
                            // 期間をまたぐ週は入れない
                            week("2026-12-15", "2026-12-21", Some(30_000.0)),
                        ],
                        broken: 0,
                    }),
                ),
                // 費用を記録していない週がある求人
                listing(
                    "2",
                    Media::Airwork,
                    Some(Weeks {
                        rows: vec![week("2026-12-01", "2026-12-07", None)],
                        broken: 0,
                    }),
                ),
                // 記録が無い求人
                listing("3", Media::Reclogi, None),
            ],
            &[],
        );
        let cost = f.cost_between(
            day_of("2026-12-01"),
            day_of("2026-12-14"),
            day_of("2026-12-30"),
        );
        assert_eq!(cost.total, Some(30_000));
        let hrh = cost.lines.iter().find(|l| l.media == Media::Hrh).unwrap();
        assert_eq!((hrh.counted, hrh.yen), (1, Some(30_000)));
        let aw = cost
            .lines
            .iter()
            .find(|l| l.media == Media::Airwork)
            .unwrap();
        assert_eq!((aw.counted, aw.yen), (0, None));
        assert!(aw.why.iter().any(|w| w.contains("費用を記録していない")));
        let reclogi = cost
            .lines
            .iter()
            .find(|l| l.media == Media::Reclogi)
            .unwrap();
        assert_eq!((reclogi.counted, reclogi.yen), (0, None));
        // 1 件も足せていなければ合計は出さない（0 円と出さない）
        let none = f.cost_between(
            day_of("2026-11-01"),
            day_of("2026-11-30"),
            day_of("2026-12-30"),
        );
        assert_eq!(none.total, None);
    }

    #[test]
    fn 表示回数は週の欠けや空の数があれば足さない() {
        let ok = facts(
            vec![listing(
                "1",
                Media::Hrh,
                Some(Weeks {
                    rows: vec![
                        week("2026-12-01", "2026-12-07", Some(1.0)),
                        week("2026-12-08", "2026-12-14", Some(1.0)),
                    ],
                    broken: 0,
                }),
            )],
            &[],
        );
        let line = &ok.perf_between(day_of("2026-12-01"), day_of("2026-12-14"))[0];
        assert_eq!(
            (line.counted, line.impressions, line.clicks),
            (1, Some(200), Some(20))
        );

        // 週が飛んでいる
        let gap = facts(
            vec![listing(
                "1",
                Media::Hrh,
                Some(Weeks {
                    rows: vec![
                        week("2026-12-01", "2026-12-07", Some(1.0)),
                        week("2026-12-15", "2026-12-21", Some(1.0)),
                    ],
                    broken: 0,
                }),
            )],
            &[],
        );
        let line = &gap.perf_between(day_of("2026-12-01"), day_of("2026-12-21"))[0];
        assert_eq!((line.counted, line.impressions), (0, None));
        assert!(line.why.iter().any(|w| w.contains("読めない")));
    }

    #[test]
    fn 週の始めは月曜() {
        assert_eq!(week_start(day_of("2026-12-30")), day_of("2026-12-28"));
        assert_eq!(week_start(day_of("2026-12-28")), day_of("2026-12-28"));
    }

    #[test]
    fn 議事の文は応募者の名前と連絡先を伏せる() {
        let out = mask_quote(
            "応募者（架空 太郎）様から 090-1234-5678 に連絡がありました",
            100,
        );
        assert!(!out.contains("架空 太郎"), "{out}");
        assert!(!out.contains("090-1234-5678"), "{out}");
        // お客様は名前ではない
        let out = mask_quote("お客様への報告でした", 100);
        assert!(out.contains("お客様"), "{out}");
        // 長い文は切る
        let long = "あ".repeat(50);
        assert_eq!(mask_quote(&long, 10).chars().count(), 11);
    }

    #[test]
    fn 議事の文はmtgの前の知らせと同じ決まりで伏せる() {
        // かっこの中に年齢があっても、名前の分は伏せる
        let out = mask_quote("応募者（架空花子・28歳）の面接日を決める", 100);
        assert!(!out.contains("架空花子"), "{out}");
        assert!(out.contains("28歳"), "{out}");
        // 「候補者：〇〇」の形
        let out = mask_quote("候補者：架空次郎 の書類を送る", 100);
        assert!(!out.contains("架空次郎"), "{out}");
        // 会議番号とパスコード
        let out = mask_quote("次回の会議ID 123 4567 8901 パスコード abc123", 100);
        assert!(!out.contains("4567"), "{out}");
        assert!(!out.contains("abc123"), "{out}");
    }
}
