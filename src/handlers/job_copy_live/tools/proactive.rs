//! 応募が急に減った案件の知らせ（テスターだけ）。読むだけで、送らない・書かない。
//!
//! 流れ（数はすべてこのファイルのコードが数える。AI は使わない）:
//! 1. 契約中の納品管理の案件ごとに、HubSpot の応募の記録（全部の媒体。応募日、無ければ作成日）を週ごとに数える。
//!    前の 8 週に 8 件以上あり、直近 4 週の 1 週あたりが前の 8 週の 35% 以下で、全部の案件の落ち方の半分以下の案件を
//!    「急に減った案件」とする。掲載の有無・職種では先に外さない。
//! 2. 一度そうなった案件は、減る前の 8 週と比べ続ける（毎週ずれる「前の 8 週」が減った後の週で埋まり、減ったまま
//!    知らせから消えるのを防ぐ）。過去 12 週のどこかの週で急に減った案件で、直近 4 週がその時の前の 8 週の 35% 以下なら残す。
//! 3. 急に減った案件を分ける: HubSpot の満了日が過ぎたまま（別の折りたたみ）／満了が 30 日以内／
//!    直近 21 日に求人を直した・公開した（手を打った後）／それ以外（手を打っていない）。
//! 4. 1 件に出すのは 5 つ: 応募の数といつから、同じ職種・地域の他社との比べ、どの求人で減ったか（媒体の週の数字はここに使う）、
//!    最後に手を打った日と何をしたか、最後の連絡と次の予定。費用と表示が一緒に減ったときだけ「予算を確かめる」を添える。
//! 5. 前の 8 週が 4〜7 件で直近 0 件の案件は、件数が少ないので別に並べる。12 週とも 0 件の案件は数だけ出す。
//!
//! 「落ちた」とは言い切らず、件数をそのまま見せる。件数が少ないときは「偶然のこともあります」と添える。
//! 人の順位は作らない。担当は名前の順に並べる。決まりの数はすべて下の定数（仮。未合意）。
use super::proactive_read::{self as read, Facts, Touch};
use super::*;
use std::collections::HashSet;
use std::time::Instant;

/// 直近の週の数（比べる窓）と、その前の週の数。
const RECENT_WEEKS: u64 = 4;
const BASE_WEEKS: u64 = 8;
/// 急に減った案件を、上の欄（手を打っていない・手を打った後）で減る前の 8 週と比べ続ける週の数。
pub(super) const FOLLOW_WEEKS: u64 = 12;
/// それを過ぎても減ったままの案件は、別の折りたたみで比べ続ける（ここまで。約半年）。
pub(super) const LONG_WEEKS: u64 = 26;
/// 応募の記録を数える週の数（追う週 + 前の 8 週 + 直近 4 週）。
pub(super) const SPAN: usize = (LONG_WEEKS + BASE_WEEKS + RECENT_WEEKS) as usize;
/// 前の 8 週にこの件数以上の応募があった案件だけを、減ったかどうか見る。
const MIN_BASE_APPS: u64 = 8;
/// 直近 4 週の 1 週あたりが、前の 8 週の 1 週あたりのこの割合以下。
const DROP_RATIO: f64 = 0.35;
/// しかも、全部の案件の落ち方のこの割合以下（全体が減った時期の減りと分ける）。
const DROP_VS_ALL: f64 = 0.5;
/// 前の 8 週がこの件数以上（`MIN_BASE_APPS` 未満）で直近 0 件の案件は、件数が少ない案件として別に並べる。
const FEW_MIN: u64 = 4;
/// 「手を打った」とみなす日数（求人の本文を変えた・公開した日から）。過ぎても減ったままなら「手を打っていない」に戻る。
pub(super) const ACTED_DAYS: u64 = 21;
/// 契約の満了がこの日数以内の案件は、満了の区分に分ける（過ぎたものは別の折りたたみ）。
const EXPIRY_DAYS: u64 = 30;
/// 同じ職種・地域の他社の、前の 8 週の応募がこの件数に満たなければ、地域を外して職種だけで比べる。
const PEER_MIN_BASE: u64 = 30;
/// 他社と比べる職種・地域の組の数（案件の応募の多い順）。
const PEER_PAIRS: usize = 2;
/// 1 求人 1 週の費用と表示が、ともに前の 8 週のこの割合以下なら「予算を確かめる」を添える。
const BUDGET_RATIO: f64 = 0.5;
/// その費用が、前の 8 週で 1 求人 1 週これ以上あったときだけ（もともと費用をかけていない求人は見ない）。
const MIN_BASE_COST: f64 = 100.0;
/// 前の 8 週がこの件数以下なら「件数が少ないので、偶然のこともあります」と添える。
const SMALL_BASE: u64 = 20;
/// 最後の連絡を探す日数。
const CONTACT_DAYS: u64 = 120;
/// 1 件に並べる求人の数（それより多ければ数だけ）。
const LISTINGS_SHOWN: usize = 6;
/// 週の数字を読む求人（直近この週数に数字がある）。
const PERF_WEEKS: u64 = 16;
/// 1 回の計算の上限（HubSpot の待ちを含む）。超えたら打ち切って「作れなかった」にする。
const BUILD_LIMIT: Duration = Duration::from_secs(25 * 60);
/// 結果を覚えておく時間と、失敗した後に作り直すまでの時間。
pub(crate) const TTL: Duration = Duration::from_secs(12 * 60 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);

// ---------------------------------------------------------------- 画面に返す形

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProactiveStatus {
    Preparing,
    Ready,
    Failed,
}
/// 1 週の応募の記録（案件の週の並び）。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveWeek {
    /// 週の始まり（M/D）。
    pub(crate) start: String,
    pub(crate) n: u32,
    /// "base"（比べる前の 8 週）・"gap"（前の 8 週と直近 4 週の間）・"recent"（直近 4 週）・"now"（今週。途中まで）。
    pub(crate) part: String,
}
/// 案件の求人 1 件の、前の 8 週 → 直近 4 週。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveListing {
    pub(crate) label: String,
    pub(crate) media: String,
    /// 掲載中・終了など（求人の状態。終えた日が分かれば添える）。
    pub(crate) status: String,
    pub(crate) url: String,
    /// HubSpot の応募の記録（前の 8 週 → 直近 4 週）。
    pub(crate) records: String,
    /// 媒体の週の数字（1 求人 1 週あたり、前 → 直近）。数字が無いときはその理由。
    pub(crate) media_line: Option<String>,
}
/// 一覧の表の 1 行に出す短い形。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveRow {
    /// 「20 → 2」
    pub(crate) counts: String,
    /// 比べた前の 8 週（「9/28〜11/22」）。減る前の 8 週と比べ続けている案件は、画面の上の期間と違う。
    pub(crate) period: String,
    /// 「11/16 の週」
    pub(crate) since: Option<String>,
    /// 「事務・中国・四国の他社 86%」
    pub(crate) peer: Option<String>,
    /// 最後に手を打った日（M/D）。
    pub(crate) last_action: Option<String>,
    /// 掲載中の求人が 1 件も無い。
    pub(crate) no_live: bool,
    /// この欄に入る理由（「12/3 に手を打ってから 3 週を過ぎても減ったまま」など）。
    pub(crate) reason: Option<String>,
    pub(crate) next_action: Option<String>,
    pub(crate) expires: Option<String>,
}
/// 急に減った案件 1 件。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveItem {
    pub(crate) deal_id: String,
    pub(crate) deal_name: String,
    pub(crate) deal_url: String,
    pub(crate) company: String,
    pub(crate) owner: String,
    pub(crate) row: ProactiveRow,
    /// 「前の 8 週（9/28〜11/22）20 件 → 直近 4 週（11/23〜12/20）2 件（1 週あたり 前の 20%）」
    pub(crate) counts: String,
    /// 減る前の 8 週と比べ続けているとき、その説明。
    pub(crate) anchor: Option<String>,
    pub(crate) since: Option<String>,
    /// 比べる前の 8 週から今週までの週ごとの応募。
    pub(crate) weeks: Vec<ProactiveWeek>,
    /// 直近 4 週より後（今週）の応募。
    pub(crate) this_week: Option<String>,
    /// 件数が少ないときの 1 行。
    pub(crate) small: Option<String>,
    pub(crate) peers: Vec<String>,
    pub(crate) listings: Vec<ProactiveListing>,
    /// 並べなかった求人の数（応募の記録が 0 件の掲載中の求人を含む）。
    pub(crate) listings_more: u32,
    /// 費用と表示が一緒に減ったときだけ。
    pub(crate) budget: Option<String>,
    /// 最後に手を打った日と何をしたか。
    pub(crate) last_action: String,
    /// 最後の連絡（一斉の案内は除く）。
    pub(crate) contact: String,
    pub(crate) next_action: Option<String>,
    /// 手を打った後の案件だけ: 打った日より後の応募と、上の区分に移る日。
    pub(crate) after: Option<String>,
    /// 満了が近い・過ぎた案件だけ。
    pub(crate) expires: Option<String>,
    pub(crate) stage: Option<String>,
    /// その案件の求人に付いているほかの取引のうち、終わった契約の番号（重複なし・昇順）。
    /// 契約が切り替わっただけかを見分けるのに使う。画面には返さない。
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) earlier: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveOwner {
    pub(crate) name: String,
    pub(crate) items: Vec<ProactiveItem>,
}
/// 件数が少ない案件（前の 8 週 4〜7 件 → 直近 0 件）。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveFew {
    pub(crate) deal_id: String,
    pub(crate) owner: String,
    pub(crate) deal_name: String,
    pub(crate) deal_url: String,
    pub(crate) company: String,
    pub(crate) counts: String,
}
/// HubSpot の満了日が過ぎたままの契約中の案件。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveExpired {
    pub(crate) deal_id: String,
    pub(crate) owner: String,
    pub(crate) deal_name: String,
    pub(crate) deal_url: String,
    pub(crate) company: String,
    /// 「2026/12/22」
    pub(crate) expires: String,
    pub(crate) stage: String,
    pub(crate) counts: String,
    /// 応募が急に減った案件だけ、詳しい中身。
    pub(crate) item: Option<ProactiveItem>,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveResponse {
    pub(crate) status: ProactiveStatus,
    pub(crate) message: Option<String>,
    pub(crate) computed_at: String,
    pub(crate) listings_at: String,
    /// 「11/23〜12/20」
    pub(crate) recent: String,
    pub(crate) base: String,
    /// 見た案件（契約中の納品管理）・前の 8 週に 8 件以上の案件・急に減った案件の数。
    pub(crate) checked: usize,
    pub(crate) eligible: usize,
    pub(crate) dropped: usize,
    /// 手を打っていない案件（担当ごと、名前の順）。
    pub(crate) open: Vec<ProactiveOwner>,
    /// 手を打った後の案件。
    pub(crate) acted: Vec<ProactiveItem>,
    /// 満了が 30 日以内の案件。
    pub(crate) expiring: Vec<ProactiveItem>,
    /// 減ってから 12 週を過ぎても減ったままの案件。
    pub(crate) long: Vec<ProactiveItem>,
    /// HubSpot の満了日が過ぎたままの契約中の案件（応募が急に減った案件には印と中身）。
    pub(crate) expired: Vec<ProactiveExpired>,
    /// 件数が少ない案件。
    pub(crate) few: Vec<ProactiveFew>,
    /// 12 週とも応募の記録が 0 件の案件の数（求人が結び付いている案件だけ）。
    pub(crate) zero: usize,
    pub(crate) overall: Option<String>,
    pub(crate) notes: Vec<String>,
    /// 直近 4 週の最後の日（知らせの DM が、数字が古くないかを見る。画面には返さない）。
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) recent_to: Option<NaiveDate>,
}
impl ProactiveResponse {
    fn status(status: ProactiveStatus, message: Option<String>) -> Self {
        Self {
            status,
            message,
            computed_at: String::new(),
            listings_at: String::new(),
            recent: String::new(),
            base: String::new(),
            checked: 0,
            eligible: 0,
            dropped: 0,
            open: vec![],
            acted: vec![],
            expiring: vec![],
            long: vec![],
            expired: vec![],
            few: vec![],
            zero: 0,
            overall: None,
            notes: vec![],
            recent_to: None,
        }
    }
}
// ---------------------------------------------------------------- 週の窓

/// 媒体ごとの週の窓。`latest` は数字のそろった最後の週の始まり。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Calendar {
    pub(crate) latest: NaiveDate,
    /// 数字の無い週（取り込みが止まった週）。直近 16 週の中だけ。
    pub(crate) holes: BTreeSet<NaiveDate>,
}
impl Calendar {
    /// 求人ごとの週の数字から作る。表示が 1 回以上ある求人が、直近 16 週の一番多い週の半分以上ある最後の週を
    /// 「最後の週」、3 割未満の週を「数字の無い週」とする。表示 0 回の行は数えない（AirWork は 11/30 の週から、
    /// 表示の無い求人にも 0 が入るようになり、それより前の週が穴に見えるため）。
    pub(crate) fn of<'a>(
        weeks: impl Iterator<Item = &'a BTreeMap<NaiveDate, read::Week>>,
    ) -> Option<Self> {
        let mut counts: BTreeMap<NaiveDate, usize> = BTreeMap::new();
        for w in weeks {
            for (day, week) in w {
                if week.impressions > 0 {
                    *counts.entry(*day).or_default() += 1;
                }
            }
        }
        let last = *counts.keys().next_back()?;
        let span: Vec<NaiveDate> = (0..16).map(|i| last - Days::new(7 * i)).collect();
        let max = span
            .iter()
            .map(|d| counts.get(d).copied().unwrap_or(0))
            .max()?;
        let latest = *span
            .iter()
            .find(|d| counts.get(d).copied().unwrap_or(0) * 2 >= max)?;
        let holes = span
            .into_iter()
            .filter(|d| *d <= latest && counts.get(d).copied().unwrap_or(0) * 10 < max * 3)
            .collect();
        Some(Self { latest, holes })
    }
    pub(crate) fn recent(&self) -> (NaiveDate, NaiveDate) {
        (self.latest - Days::new(7 * (RECENT_WEEKS - 1)), self.latest)
    }
    pub(crate) fn base(&self) -> (NaiveDate, NaiveDate) {
        let (from, _) = self.recent();
        (from - Days::new(7 * BASE_WEEKS), from - Days::new(7))
    }
    /// 窓の中の合計。媒体全体で数字の無い週は抜く（1 求人 1 週あたりで比べるので、抜いても値は偏らない）。
    pub(crate) fn sum(&self, f: &Facts, (from, to): (NaiveDate, NaiveDate)) -> Sum {
        let mut s = window(f, (from, to));
        for hole in self.holes.iter().filter(|d| **d >= from && **d <= to) {
            s.sub(&window(f, (*hole, *hole)));
        }
        s
    }
}
fn md(day: NaiveDate) -> String {
    day.format("%-m/%-d").to_string()
}
/// 応募の記録を数える週（週の始まりは HRハッカーの週の数字にそろえる）。
/// 古い方から「追う 12 週」「前の 8 週」「直近 4 週」。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Windows {
    /// 数え始める週の始まり（追う 12 週の最初）。
    pub(crate) first: NaiveDate,
    pub(crate) base_from: NaiveDate,
    pub(crate) recent_from: NaiveDate,
    /// 直近 4 週の最後の日（その日を含む）。
    pub(crate) recent_to: NaiveDate,
}
impl Windows {
    pub(crate) fn of(latest: NaiveDate) -> Self {
        let recent_from = latest - Days::new(7 * (RECENT_WEEKS - 1));
        let base_from = recent_from - Days::new(7 * BASE_WEEKS);
        Self {
            first: base_from - Days::new(7 * LONG_WEEKS),
            base_from,
            recent_from,
            recent_to: latest + Days::new(6),
        }
    }
    /// 数える週の何番目か（古い方から 0）。外なら None。
    pub(crate) fn week(&self, day: NaiveDate) -> Option<usize> {
        (day >= self.first && day <= self.recent_to)
            .then(|| ((day - self.first).num_days() / 7) as usize)
    }
    fn start(&self, i: usize) -> NaiveDate {
        self.first + Days::new(7 * i as u64)
    }
}
/// `k` 週前の時点の「前の 8 週」と「直近 4 週」（週の番号の範囲）。`k = 0` が今。
pub(super) fn span(k: usize) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let b = LONG_WEEKS as usize - k;
    let r = b + BASE_WEEKS as usize;
    (b..r, r..r + RECENT_WEEKS as usize)
}
/// 今の直近 4 週。
fn now_recent() -> std::ops::Range<usize> {
    span(0).1
}
fn total(weekly: &[u32], range: std::ops::Range<usize>) -> u64 {
    weekly[range].iter().map(|n| u64::from(*n)).sum()
}

// ---------------------------------------------------------------- 求人の週の数字

/// 求人 1 件の、窓の中の合計。最初の週（出し始めで数字が跳ねる）と表示 0 回の週は数えない。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sum {
    pub(crate) weeks: u32,
    pub(crate) impressions: u64,
    pub(crate) clicks: u64,
    pub(crate) apps: u64,
    pub(crate) cost: u64,
}
impl Sum {
    fn sub(&mut self, o: &Sum) {
        self.weeks -= o.weeks;
        self.impressions -= o.impressions;
        self.clicks -= o.clicks;
        self.apps -= o.apps;
        self.cost -= o.cost;
    }
    fn add(&mut self, o: &Sum) {
        self.weeks += o.weeks;
        self.impressions += o.impressions;
        self.clicks += o.clicks;
        self.apps += o.apps;
        self.cost += o.cost;
    }
    fn per_week(&self, v: u64) -> Option<f64> {
        (self.weeks > 0).then(|| v as f64 / f64::from(self.weeks))
    }
}
pub(super) fn window(facts: &Facts, (from, to): (NaiveDate, NaiveDate)) -> Sum {
    let first = facts.weeks.keys().next().copied();
    let mut s = Sum::default();
    for (day, w) in facts.weeks.range(from..=to) {
        if Some(*day) == first || w.impressions == 0 {
            continue;
        }
        s.weeks += 1;
        s.impressions += w.impressions;
        s.clicks += w.clicks;
        s.apps += w.apps;
        s.cost += w.cost;
    }
    s
}
fn n1(v: f64) -> String {
    if v >= 10.0 {
        format!("{:.0}", v)
    } else {
        format!("{:.1}", v)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}
fn comma(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 求人の週の数字の状態（数字の穴を「減った」と読み違えないため）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Health {
    Usable,
    /// 掲載中なのに週の数字が 1 つも無い（紐付け漏れの疑い）。
    NoData,
    /// 週の数字の求人番号が違う（結び付けの誤り）。
    WrongJob,
    /// 掲載中なのに、最後の週まで数字が来ていない（取得が止まった）。
    Stale,
    /// 掲載中だが、最後の週より後に出したので、まだ数字が無い。
    New,
    /// 掲載していない（終わった・出す前）で、直近 4 週に数字も無い。
    Off,
}
pub(super) fn is_live(row: &Listing) -> bool {
    row.publication_status.as_deref() == Some("掲載中")
}
pub(super) fn health(row: &Listing, facts: Option<&Facts>, cal: &Calendar) -> Health {
    let live = is_live(row);
    let new = || {
        row.listing_started_on
            .as_deref()
            .and_then(owner_todo::date)
            .is_some_and(|d| d >= cal.latest)
    };
    let missing = || match (live, new()) {
        (false, _) => Health::Off,
        (true, true) => Health::New,
        (true, false) => Health::NoData,
    };
    let Some(f) = facts else {
        return missing();
    };
    if f.wrong_job {
        return Health::WrongJob;
    }
    let (from, _) = cal.recent();
    match f.weeks.keys().next_back().copied() {
        None => missing(),
        Some(d) if d >= from && (d >= cal.latest || !live) => Health::Usable,
        Some(_) if live => Health::Stale,
        Some(_) => Health::Off,
    }
}

// ---------------------------------------------------------------- 応募の記録の数え方

/// 前の 8 週・直近 4 週の 1 週あたりの割合（前を 1 とする）。
pub(super) fn ratio(base: u64, recent: u64) -> Option<f64> {
    (base > 0).then(|| (recent as f64 / RECENT_WEEKS as f64) / (base as f64 / BASE_WEEKS as f64))
}
/// 急に減ったか: 前の 8 週に 8 件以上、1 週あたりが 35% 以下、全部の案件の落ち方の半分以下。
pub(super) fn dropped(base: u64, recent: u64, all: Option<f64>) -> bool {
    base >= MIN_BASE_APPS
        && ratio(base, recent)
            .is_some_and(|r| r <= DROP_RATIO && all.is_none_or(|a| r <= a * DROP_VS_ALL))
}
/// いつから減ったか: 前の 8 週の 1 週あたりより多く来た最後の週の、次の週（`weekly` の何番目か）。
pub(super) fn since(weekly: &[u32], base: u64) -> Option<usize> {
    let avg = base as f64 / BASE_WEEKS as f64;
    let last = weekly.iter().rposition(|n| f64::from(*n) > avg)?;
    (last + 1 < weekly.len()).then_some(last + 1)
}

/// 案件ごとの応募の記録（同じ応募は 1 回）。
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct DealRecords {
    /// 数える週（`SPAN` 週）ごとの数。
    pub(crate) weekly: Vec<u32>,
    /// 応募の日（古い順、数える週の後ろの今日までを含む）。
    pub(crate) days: Vec<NaiveDate>,
}
impl DealRecords {
    fn empty() -> Self {
        Self {
            weekly: vec![0; SPAN],
            days: vec![],
        }
    }
    /// 今の前の 8 週と直近 4 週。
    pub(crate) fn now(&self) -> (u64, u64) {
        let (b, r) = span(0);
        (total(&self.weekly, b), total(&self.weekly, r))
    }
    fn after(&self, day: NaiveDate) -> usize {
        self.days.iter().filter(|d| **d > day).count()
    }
}
/// 急に減ったと見る時点。`k` 週前の時点で急に減っていて、今もその時の前の 8 週の 35% 以下。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Anchor {
    pub(crate) k: usize,
    /// 比べる前の 8 週の数と、今の直近 4 週の数。
    pub(crate) base: u64,
    pub(crate) recent: u64,
}
/// 急に減った案件か。今と過去 26 週のどこかの時点で急に減っていて（その時の決まりで当たり）、今の直近 4 週が
/// その時の前の 8 週の 35% 以下なら残す。当たる時点がいくつかあれば、前の 8 週の一番多い時点（同じなら新しい方）で比べる。
/// 毎週ずれる前の 8 週は、減った後の週で埋まって数が小さくなる。小さくなった数と比べると「減った」が見えにくくなり、
/// やがて 8 件を切って消えるので、減り始める前の数と比べ続ける。
pub(super) fn anchor(rec: &DealRecords, totals: &[u64]) -> Option<Anchor> {
    let all = |k: usize| {
        let (b, r) = span(k);
        ratio(totals[b].iter().sum(), totals[r].iter().sum())
    };
    let recent = total(&rec.weekly, now_recent());
    (0..=LONG_WEEKS as usize)
        .filter_map(|k| {
            let (b, r) = span(k);
            let (b, r) = (total(&rec.weekly, b), total(&rec.weekly, r));
            (dropped(b, r, all(k)) && ratio(b, recent).is_some_and(|x| x <= DROP_RATIO))
                .then_some(Anchor { k, base: b, recent })
        })
        .max_by(|a, b| a.base.cmp(&b.base).then(b.k.cmp(&a.k)))
}

// ---------------------------------------------------------------- 材料と組み立て

pub(super) struct Inputs<'a> {
    pub(crate) base: &'a Base,
    /// 求人の週の数字と本文・状態の履歴（読めた求人だけ）。
    pub(crate) facts: &'a HashMap<String, Facts>,
    pub(crate) calendars: &'a HashMap<&'static str, Calendar>,
    pub(crate) windows: Windows,
    /// 応募 1 件ずつの日と、結び付いた求人。
    pub(crate) apps: &'a [(NaiveDate, Vec<String>)],
    pub(crate) today: NaiveDate,
    pub(crate) owners: &'a [owner_todo::Owner],
    /// 案件 → 最後の連絡（HubSpot）。読めなければ空。
    pub(crate) touches: &'a HashMap<String, Touch>,
    /// 案件 → 録画に記録された最後の MTG の日（コンサルKPI のシート）。読めなければ空。
    pub(crate) mtgs: &'a HashMap<String, NaiveDate>,
    /// 取引 → HubSpot のステージの名前。
    pub(crate) stages: &'a HashMap<String, String>,
}

/// 索引から作る、求人ごとの職種・地域・会社の鍵と、取引ごとの求人。
pub(super) struct Layout {
    pub(crate) by_deal: HashMap<String, Vec<usize>>,
    /// 求人 → 今の契約の取引。
    pub(crate) deal_of: HashMap<String, String>,
    pub(crate) kinds: Vec<Option<String>>,
    pub(crate) regions: Vec<Option<&'static str>>,
    /// 求人 → 同じ会社かを見る鍵。
    pub(crate) companies: Vec<String>,
}
pub(super) fn layout(base: &Base) -> Layout {
    let rows = &base.index.records;
    let mut by_deal: HashMap<String, Vec<usize>> = HashMap::new();
    let mut deal_of = HashMap::new();
    let mut companies = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        match base.contract(row) {
            Some(c) => {
                by_deal.entry(c.deal.id.clone()).or_default().push(i);
                deal_of.insert(row.id.clone(), c.deal.id.clone());
                companies.push(
                    base.company_id(c.deal)
                        .map(|id| format!("会社{id}"))
                        .unwrap_or_else(|| format!("取引{}", c.deal.id)),
                );
            }
            None => companies.push(format!("求人{}", row.id)),
        }
    }
    Layout {
        by_deal,
        deal_of,
        kinds: rows.iter().map(occupation::of).collect(),
        regions: rows
            .iter()
            .map(|r| r.prefecture.as_deref().and_then(similar::region))
            .collect(),
        companies,
    }
}

/// 案件管理の母集団から外れる取引のうち、ステージがオプションでないもの (紹介料・名前だけのオプション。D155)
fn excluded_by_name(d: &Deal) -> bool {
    let (name, stage) = (
        d.name.as_deref().unwrap_or(""),
        d.stage.as_deref().unwrap_or(""),
    );
    crate::handlers::cs_dashboard::is_excluded_deal(name, stage) && !is_option(d)
}

/// 比べる対象の案件: 契約中の納品管理。
pub(super) fn candidates(base: &Base) -> Vec<&Deal> {
    base.index
        .deals
        .iter()
        .filter(|d| Base::active(d) && is_delivery(d.pipeline.as_deref()))
        // 紹介料の取引と、名前だけでオプションと分かる取引は、案件管理と同じ判定で外す (D155)。
        // ステージがオプションの契約は、満了日の扱いが違うので今までどおり残す (ADR-049)
        .filter(|d| !excluded_by_name(d))
        .collect()
}

/// 求人ごと・案件ごと・全体の、週ごとの応募の記録。
pub(super) struct Counted {
    pub(crate) by_listing: HashMap<String, Vec<u32>>,
    pub(crate) by_deal: HashMap<String, DealRecords>,
    /// 全部の応募の週ごとの数。
    pub(crate) totals: Vec<u64>,
}
impl Counted {
    /// 求人の `k` 週前の時点の前の 8 週と、今の直近 4 週。
    fn listing(&self, id: &str, k: usize) -> (u64, u64) {
        self.by_listing
            .get(id)
            .map_or((0, 0), |w| (total(w, span(k).0), total(w, now_recent())))
    }
    /// 全部の案件の今の落ち方。
    fn all(&self) -> Option<f64> {
        let (b, r) = span(0);
        ratio(self.totals[b].iter().sum(), self.totals[r].iter().sum())
    }
}
pub(super) fn count(input: &Inputs, layout: &Layout) -> Counted {
    let w = input.windows;
    let mut by_listing: HashMap<String, Vec<u32>> = HashMap::new();
    let mut by_deal: HashMap<String, DealRecords> = HashMap::new();
    let mut totals = vec![0u64; SPAN];
    for (day, listings) in input.apps {
        let week = w.week(*day);
        if let Some(i) = week {
            totals[i] += 1;
            for l in listings {
                by_listing.entry(l.clone()).or_insert_with(|| vec![0; SPAN])[i] += 1;
            }
        }
        let deals: BTreeSet<&String> = listings
            .iter()
            .filter_map(|l| layout.deal_of.get(l))
            .collect();
        for deal in deals {
            let r = by_deal
                .entry(deal.clone())
                .or_insert_with(DealRecords::empty);
            if *day >= w.first && *day <= input.today {
                r.days.push(*day);
            }
            if let Some(i) = week {
                r.weekly[i] += 1;
            }
        }
    }
    for r in by_deal.values_mut() {
        r.days.sort();
    }
    Counted {
        by_listing,
        by_deal,
        totals,
    }
}

/// 求人を直した・公開した 1 回。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Action {
    pub(crate) day: NaiveDate,
    /// 「給与（月給 300,000円 → 月給 240,000円）」「仕事内容」「求人を公開し直した」など。
    pub(crate) what: String,
    /// 本文の変更なら true（公開・公開し直しは false）。
    pub(crate) change: bool,
    /// 公開し直した（同じ求人か同じ名前の求人を前にも公開していた）。
    pub(crate) again: bool,
}
/// 補足の項目の変更が、この日に履歴を読んだ案件のこの割合以上（かつ `TEMPLATE_MIN_DEALS` 件以上）で
/// あったら、その日の補足の変更はまとめて入れた書き換え（ひな形）とみなし、手を打ったことに数えない。
const TEMPLATE_SHARE: f64 = 0.1;
const TEMPLATE_MIN_DEALS: usize = 10;
/// 補足の項目をまとめて書き換えた日。
pub(super) fn template_days(input: &Inputs, layout: &Layout) -> HashSet<NaiveDate> {
    let mut read: HashSet<&str> = HashSet::new();
    let mut by_day: HashMap<NaiveDate, HashSet<&str>> = HashMap::new();
    for (id, f) in input.facts {
        let Some(deal) = layout.deal_of.get(id) else {
            continue;
        };
        if f.history_from.is_some() {
            read.insert(deal.as_str());
        }
        for c in f.changes.iter().filter(|c| c.field == read::EXTRAS) {
            by_day.entry(c.day).or_default().insert(deal.as_str());
        }
    }
    let need = (read.len() as f64 * TEMPLATE_SHARE).max(TEMPLATE_MIN_DEALS as f64);
    by_day
        .into_iter()
        .filter(|(_, d)| d.len() as f64 >= need)
        .map(|(day, _)| day)
        .collect()
}
/// 案件の求人で、本文を変えた・公開した日と、何をしたか（新しい順）。
/// 公開した日は、求人の状態（`kyuujin_status`）の履歴で「公開中」になった日。
pub(super) fn actions(
    input: &Inputs,
    layout: &Layout,
    deal: &Deal,
    template: &HashSet<NaiveDate>,
) -> Vec<Action> {
    let rows = layout.by_deal.get(&deal.id).map_or(&[][..], Vec::as_slice);
    let row = |i: usize| &input.base.index.records[i];
    let facts = |i: usize| input.facts.get(&row(i).id);
    let mut done: Vec<Action> = vec![];
    for &i in rows {
        let Some(f) = facts(i) else { continue };
        for c in &f.changes {
            if c.field == read::EXTRAS && template.contains(&c.day) {
                continue;
            }
            let what = if c.before.is_empty() && c.after.is_empty() {
                c.field.to_owned()
            } else {
                format!("{}（{} → {}）", c.field, c.before, c.after)
            };
            done.push(Action {
                day: c.day,
                what,
                change: true,
                again: false,
            });
        }
        for &d in &f.published {
            // 同じ求人をもっと前に公開していた・同じ名前の求人をもっと前に公開していたら「公開し直した」。
            let again = f.published.iter().any(|x| *x < d)
                || rows.iter().any(|&j| {
                    j != i
                        && row(j).title.is_some()
                        && row(j).title == row(i).title
                        && facts(j).is_some_and(|g| g.published.iter().any(|x| *x < d))
                });
            done.push(Action {
                day: d,
                what: if again {
                    "求人を公開し直した"
                } else {
                    "求人を公開した"
                }
                .into(),
                change: false,
                again,
            });
        }
    }
    done.sort();
    done.dedup();
    done.reverse();
    done
}
/// 出し直しが何回続いたら、続きの最初の日から数えるか。
const CHAIN_MIN: usize = 3;
/// 「手を打った」とみなす日。ふだんは最後に手を打った日。
/// 公開し直しが 21 日以内の間を空けて 3 回以上続くとき（同じ求人を毎日出し直すなど）だけ、
/// 続きの最初の日（その前の本文の変更・公開を含む）から数える。
/// そうしないと、出し直すたびに日が動き、いつまでも「手を打った後」のままになる。
/// 1〜2 回出し直しただけなら、その日に手を打ったとみなす。
pub(super) fn acted_from(done: &[Action]) -> Option<NaiveDate> {
    let mut asc: Vec<&Action> = done.iter().collect();
    asc.sort_by_key(|a| a.day);
    let last = asc.last()?.day;
    let mut start: Option<NaiveDate> = None;
    let mut again: BTreeSet<NaiveDate> = BTreeSet::new();
    let mut prev: Option<NaiveDate> = None;
    for a in asc {
        let chained = a.again && prev.is_some_and(|p| (a.day - p).num_days() <= ACTED_DAYS as i64);
        if !chained {
            start = Some(a.day);
            again.clear();
        }
        if a.again {
            again.insert(a.day);
        }
        prev = Some(a.day);
    }
    if again.len() >= CHAIN_MIN {
        start
    } else {
        Some(last)
    }
}
/// 何をしたか（日ごとにまとめ、新しい 3 日分）。
fn action_text(done: &[Action]) -> String {
    let Some(last) = done.first().map(|a| a.day) else {
        return "記録に残る範囲（HRハッカーは 10/9 から、AirWork は 11 月下旬から）で、求人の本文の変更・公開は無い。".into();
    };
    let mut days: Vec<(NaiveDate, Vec<&Action>)> = vec![];
    for a in done {
        match days.last_mut() {
            Some((d, list)) if *d == a.day => list.push(a),
            _ => days.push((a.day, vec![a])),
        }
    }
    let one = |(day, list): &(NaiveDate, Vec<&Action>)| -> String {
        let mut changed: Vec<&str> = vec![];
        let mut published: Vec<&str> = vec![];
        for a in list {
            let into = if a.change {
                &mut changed
            } else {
                &mut published
            };
            if !into.contains(&a.what.as_str()) {
                into.push(&a.what);
            }
        }
        // 同じ日に値つきの「給与（… → …）」があれば、値の無い「給与」（別の求人）は重ねない。
        let detailed: Vec<String> = changed.iter().map(|w| w.to_string()).collect();
        changed.retain(|w| !detailed.iter().any(|d| d.starts_with(&format!("{w}（"))));
        let mut parts = vec![];
        if !changed.is_empty() {
            parts.push(format!("{}を変えた", changed.join("・")));
        }
        parts.extend(published.iter().map(|s| s.to_string()));
        format!("{} {}", md(*day), parts.join("・"))
    };
    let what: Vec<String> = days.iter().take(3).map(one).collect();
    format!("{}（最後は {}）", what.join("／"), md(last))
}
fn contact_text(t: Option<&Touch>, mtg: Option<NaiveDate>) -> String {
    let mut parts: Vec<(NaiveDate, &str)> = vec![];
    let meeting = t.and_then(|t| t.meeting).max(mtg);
    if let Some(t) = t {
        for (d, label) in [(t.call, "電話"), (t.email, "送ったメール")] {
            if let Some(d) = d {
                parts.push((d, label));
            }
        }
    }
    if let Some(d) = meeting {
        parts.push((d, "MTG"));
    }
    if parts.is_empty() {
        return format!(
            "直近 {CONTACT_DAYS} 日の記録に、電話・送ったメール・MTG が無い（年末年始などの案内と、応募のお知らせは除く）。"
        );
    }
    parts.sort_by_key(|p| std::cmp::Reverse(p.0));
    parts
        .iter()
        .map(|(d, l)| format!("{l} {}", md(*d)))
        .collect::<Vec<_>>()
        .join("・")
}
fn next_action(deal: &Deal, today: NaiveDate) -> Option<String> {
    let raw = deal.assignment.actionyotei.as_deref()?;
    let parsed = owner_todo::date(raw);
    let day = parsed.map_or_else(|| raw.to_owned(), md);
    let past = if parsed.is_some_and(|d| d < today) {
        "（過ぎています）"
    } else {
        ""
    };
    Some(match deal.assignment.actionnaiyou.as_deref() {
        Some(what) => format!("{day}{past} {what}"),
        None => format!("{day}{past}（内容は未入力）"),
    })
}
fn pct(r: f64) -> String {
    format!("{:.0}%", r * 100.0)
}

/// 同じ職種・地域の他社（同じ会社の求人は入れない）との比べ。案件の応募の多い職種・地域の組から 2 つまで。
/// 他社も、案件と同じ時点の前の 8 週と、今の直近 4 週で比べる。返すのは（文、表に出す短い形）。
fn peers(
    layout: &Layout,
    counted: &Counted,
    rows: &[usize],
    records: &[Listing],
    own_key: &str,
    k: usize,
) -> (Vec<String>, Option<String>) {
    let n = |i: usize| counted.listing(&records[i].id, k);
    let mut pairs: BTreeMap<(String, Option<&'static str>), u64> = BTreeMap::new();
    for &i in rows {
        if let Some(kind) = &layout.kinds[i] {
            *pairs.entry((kind.clone(), layout.regions[i])).or_default() += n(i).0;
        }
    }
    let mut pairs: Vec<((String, Option<&'static str>), u64)> = pairs.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if pairs.is_empty() {
        return (
            vec!["求人の職種が今の区分で分けられないため、他社と比べていません。".into()],
            None,
        );
    }
    let sum = |kind: &str, region: Option<&'static str>| -> (u64, u64) {
        let mut s = (0, 0);
        for (i, kd) in layout.kinds.iter().enumerate() {
            if kd.as_deref() != Some(kind)
                || layout.companies[i] == own_key
                || region.is_some_and(|r| layout.regions[i] != Some(r))
            {
                continue;
            }
            let (b, r) = n(i);
            s.0 += b;
            s.1 += r;
        }
        s
    };
    let mut out = vec![];
    let mut short = None;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for ((kind, region), _) in pairs.iter().take(PEER_PAIRS) {
        let local = region.map(|r| (r, sum(kind, Some(r))));
        let (label, (b, r)) = match local {
            Some((reg, s)) if s.0 >= PEER_MIN_BASE => (format!("{kind}・{reg}"), s),
            _ => (format!("{kind}・全国"), sum(kind, None)),
        };
        if !seen.insert(label.clone()) {
            continue;
        }
        out.push(match ratio(b, r).filter(|_| b >= PEER_MIN_BASE) {
            Some(x) => {
                short.get_or_insert_with(|| format!("{label}の他社 {}", pct(x)));
                format!(
                    "{label}の他社 {}（前の 8 週 {} 件 → 直近 4 週 {} 件）",
                    pct(x),
                    comma(b),
                    comma(r)
                )
            }
            None => format!("{label}の他社は応募が少なく（前の 8 週 {b} 件）、比べていません"),
        });
    }
    (out, short)
}

/// どの求人で減ったか（応募の記録と、媒体の週の数字）。
fn listing_lines(
    input: &Inputs,
    counted: &Counted,
    rows: &[usize],
    k: usize,
) -> (Vec<ProactiveListing>, u32) {
    let records = &input.base.index.records;
    let mut list: Vec<(i64, bool, usize)> = rows
        .iter()
        .filter_map(|&i| {
            let (b, r) = counted.listing(&records[i].id, k);
            let live = is_live(&records[i]);
            (b + r > 0).then_some((b as i64 - 2 * r as i64, live, i))
        })
        .collect();
    list.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    // 並べない求人: 応募の記録が 0 件の掲載中の求人と、並べきれなかった求人。
    let quiet = rows
        .iter()
        .filter(|&&i| {
            let (b, r) = counted.listing(&records[i].id, k);
            is_live(&records[i]) && b + r == 0
        })
        .count();
    let more = (list.len().saturating_sub(LISTINGS_SHOWN) + quiet) as u32;
    let lines = list
        .iter()
        .take(LISTINGS_SHOWN)
        .map(|&(_, _, i)| {
            let row = &records[i];
            let (b, r) = counted.listing(&row.id, k);
            let status = row
                .publication_status
                .clone()
                .unwrap_or_else(|| "（状態なし）".into());
            let ended = input
                .facts
                .get(&row.id)
                .and_then(|f| f.ended)
                .filter(|_| !is_live(row));
            ProactiveListing {
                label: row
                    .title
                    .clone()
                    .or_else(|| occupation::label(row).map(str::to_owned))
                    .unwrap_or_else(|| "（求人名なし）".into()),
                media: applied::media_label(row.media).into(),
                status: match ended {
                    Some(d) => format!("{status}（{} に終了）", md(d)),
                    None => status,
                },
                url: listing_url(&row.id),
                records: format!("{b} 件 → {r} 件"),
                media_line: media_line(input, row),
            }
        })
        .collect();
    (lines, more)
}
fn media_line(input: &Inputs, row: &Listing) -> Option<String> {
    let media: &str = row.media;
    let Some(cal) = input.calendars.get(media) else {
        return (media != "hrh" && media != "airwork")
            .then(|| "この媒体は、週の数字を持っていない。".into());
    };
    let facts = input.facts.get(&row.id);
    match health(row, facts, cal) {
        Health::NoData => {
            return Some("媒体の週の数字が 1 つも無い（求人と数字の結び付け漏れの疑い）。".into())
        }
        Health::WrongJob => return Some("媒体の週の数字の求人番号が、この求人と違う。".into()),
        Health::Stale => {
            return Some(format!(
                "媒体の週の数字が {} の週まで来ていない（取り込みが止まっている疑い）。",
                md(cal.latest)
            ))
        }
        Health::New => return Some("出したばかりで、媒体の週の数字はまだ無い。".into()),
        Health::Usable | Health::Off => {}
    }
    let none = || {
        Some(if media == "airwork" {
            "12 週とも媒体の週の数字が無い（AirWork は有料の広告を出した週だけ数字が入る）。".into()
        } else {
            "12 週とも媒体の週の数字が無い。".into()
        })
    };
    let Some(f) = facts else { return none() };
    let (b, r) = (cal.sum(f, cal.base()), cal.sum(f, cal.recent()));
    if b.weeks == 0 && r.weeks == 0 {
        return none();
    }
    let pair = |get: fn(&Sum) -> u64, unit: &str| -> String {
        let one = |s: &Sum| {
            s.per_week(get(s))
                .map_or("—".into(), |v| comma(v.round() as u64))
        };
        format!("{} → {}{unit}", one(&b), one(&r))
    };
    let apps = |s: &Sum| s.per_week(s.apps).map_or("—".into(), n1);
    Some(format!(
        "媒体の数字（1 週あたり、前 → 直近）: 表示 {}・クリック {}・費用 {}・応募 {} → {}",
        pair(|s| s.impressions, " 回"),
        pair(|s| s.clicks, " 回"),
        pair(|s| s.cost, " 円"),
        apps(&b),
        apps(&r),
    ))
}
/// 費用と表示が一緒に減ったか（媒体ごと、前の 8 週と直近 4 週の両方で数字のある求人だけの 1 求人 1 週あたり）。
/// 費用の大きい求人の掲載を終えただけでは平均が下がるので、終えた求人・出したばかりの求人は入れない。
fn budget(input: &Inputs, rows: &[usize]) -> Option<String> {
    let records = &input.base.index.records;
    let mut lines = vec![];
    for media in ["hrh", "airwork"] {
        let Some(cal) = input.calendars.get(media) else {
            continue;
        };
        let (mut b, mut r) = (Sum::default(), Sum::default());
        for &i in rows {
            let row = &records[i];
            if row.media != media {
                continue;
            }
            let Some(f) = input.facts.get(&row.id) else {
                continue;
            };
            if health(row, Some(f), cal) != Health::Usable {
                continue;
            }
            // 前の 8 週と、直近 4 週の最後の日まで掲載していた求人だけ（途中で終えた求人は入れない）。
            // 終えた後の週にも表示が少し残るので、表示の数でなく求人の状態の履歴で見る。
            let (x, y) = (cal.sum(f, cal.base()), cal.sum(f, cal.recent()));
            let (_, last_week) = cal.recent();
            let to_the_end = match f.history_from {
                Some(_) => f.ended.is_none_or(|d| d > last_week + Days::new(6)),
                None => is_live(row),
            } && f.weeks.get(&cal.latest).is_some_and(|w| w.impressions > 0);
            if x.weeks == 0 || y.weeks == 0 || !to_the_end {
                continue;
            }
            b.add(&x);
            r.add(&y);
        }
        let (Some(bc), Some(rc), Some(bi), Some(ri)) = (
            b.per_week(b.cost),
            r.per_week(r.cost),
            b.per_week(b.impressions),
            r.per_week(r.impressions),
        ) else {
            continue;
        };
        if bc >= MIN_BASE_COST && bi > 0.0 && rc <= bc * BUDGET_RATIO && ri <= bi * BUDGET_RATIO {
            lines.push(format!(
                "{}: 前の 8 週から直近 4 週の最後まで掲載していた求人の 1 求人 1 週あたりの費用 {} → {} 円、表示 {} → {} 回と、一緒に減っています",
                applied::media_label(media),
                comma(bc.round() as u64),
                comma(rc.round() as u64),
                comma(bi.round() as u64),
                comma(ri.round() as u64)
            ));
        }
    }
    (!lines.is_empty()).then(|| {
        format!(
            "{}。予算が下がっていないか確かめてください。",
            lines.join("。")
        )
    })
}

/// 急に減った案件の区分。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    Open,
    Acted,
    Expiring,
    Expired,
    /// 減ってから 12 週を過ぎても減ったまま（手を打った後の 21 日は「手を打った後」に出す）。
    Long,
}
impl Group {
    /// 画面の欄の名前（「…に移ります」の文に使う）。
    fn label(self) -> &'static str {
        match self {
            Group::Open => "手を打ってから 3 週たった・打っていない案件",
            Group::Acted => "手を打った後の案件",
            Group::Expiring => "満了 30 日以内の案件",
            Group::Expired => "満了日を過ぎた契約（畳んだ欄）",
            Group::Long => "12 週を過ぎても減ったままの案件（畳んだ欄）",
        }
    }
}
/// 欄の決め方。`k` は減ったと見た時点（何週前か）。オプションの契約は、満了日が過ぎていても正しい値なので、
/// 過ぎた満了日を見ない（ほかの案件と同じ欄に入れる）。
fn group_of(
    expiry: Option<NaiveDate>,
    option: bool,
    start: Option<NaiveDate>,
    k: usize,
    today: NaiveDate,
) -> Group {
    let expiry = expiry.filter(|d| !(option && *d < today));
    if expiry.is_some_and(|d| d < today) {
        Group::Expired
    } else if expiry.is_some_and(|d| d <= today + Days::new(EXPIRY_DAYS)) {
        Group::Expiring
    } else if start.is_some_and(|d| d + Days::new(ACTED_DAYS) >= today) {
        Group::Acted
    } else if k > FOLLOW_WEEKS as usize {
        Group::Long
    } else {
        Group::Open
    }
}
fn ymd(d: NaiveDate) -> String {
    d.format("%Y/%m/%d").to_string()
}

/// 日付を 1〜4 週進めて同じ決まりで計算したときの、案件ごとの欄（`sections` の値）。週の数 → 案件 → 欄。
pub(super) type Ahead = HashMap<u64, BTreeMap<String, &'static str>>;

pub(super) fn assemble(input: &Inputs) -> (ProactiveResponse, Vec<Value>) {
    assemble_with(input, None)
}
/// `ahead` があれば、手を打った後の案件の「移る先」を、日付を進めた計算の結果から書く。
/// 無ければ、今の決まりから見込む（減ったと見た時点が同じだけ古くなるとして）。
pub(super) fn assemble_with(
    input: &Inputs,
    ahead: Option<&Ahead>,
) -> (ProactiveResponse, Vec<Value>) {
    let base = input.base;
    let records = &base.index.records;
    let layout = layout(base);
    let counted = count(input, &layout);
    let template = template_days(input, &layout);
    let w = input.windows;
    let names: HashMap<&str, &str> = input
        .owners
        .iter()
        .map(|o| (o.id.as_str(), o.name.as_str()))
        .collect();
    let owner_name = |d: &Deal| -> String {
        d.assignment
            .consultant
            .as_deref()
            .and_then(|id| names.get(id).copied())
            .map(str::to_owned)
            .unwrap_or_else(|| "（担当コンサルが入っていない案件）".into())
    };
    let stage_of = |d: &Deal| {
        input
            .stages
            .get(&d.id)
            .cloned()
            .unwrap_or_else(|| "（ステージが分からない）".into())
    };
    let empty = DealRecords::empty();
    let deals = candidates(base);
    let mut eligible = 0;
    let mut zero = 0;
    let mut unlinked = 0;
    let mut few: Vec<(u64, ProactiveFew)> = vec![];
    let mut open: BTreeMap<String, Vec<(f64, ProactiveItem)>> = BTreeMap::new();
    let mut acted: Vec<(f64, ProactiveItem)> = vec![];
    let mut expiring: Vec<(NaiveDate, ProactiveItem)> = vec![];
    let mut long: Vec<(f64, ProactiveItem)> = vec![];
    let mut expired: Vec<(bool, NaiveDate, ProactiveExpired)> = vec![];
    let mut detail: Vec<Value> = vec![];
    for deal in &deals {
        let rec = counted.by_deal.get(&deal.id).unwrap_or(&empty);
        let (b0, r0) = rec.now();
        if b0 >= MIN_BASE_APPS {
            eligible += 1;
        }
        let now_counts = format!("前の 8 週 {b0} 件 → 直近 4 週 {r0} 件");
        let expiry = deal
            .assignment
            .contract_expiration_date
            .as_deref()
            .and_then(owner_todo::date);
        let option = is_option(deal);
        let past_expiry = expiry.filter(|d| *d < input.today && !option);
        let picked = anchor(rec, &counted.totals);
        let Some(anchor) = picked else {
            if let Some(d) = past_expiry {
                expired.push((
                    false,
                    d,
                    ProactiveExpired {
                        deal_id: deal.id.clone(),
                        owner: owner_name(deal),
                        deal_name: deal.name.clone().unwrap_or_default(),
                        deal_url: deal_url(&deal.id),
                        company: base.company(deal),
                        expires: ymd(d),
                        stage: stage_of(deal),
                        counts: now_counts,
                        item: None,
                    },
                ));
                continue;
            }
            if b0 == 0 && r0 == 0 {
                if layout.by_deal.contains_key(&deal.id) {
                    zero += 1;
                } else {
                    unlinked += 1;
                }
            } else if (FEW_MIN..MIN_BASE_APPS).contains(&b0) && r0 == 0 {
                few.push((
                    b0,
                    ProactiveFew {
                        deal_id: deal.id.clone(),
                        owner: owner_name(deal),
                        deal_name: deal.name.clone().unwrap_or_default(),
                        deal_url: deal_url(&deal.id),
                        company: base.company(deal),
                        counts: now_counts,
                    },
                ));
            }
            continue;
        };
        let (b, r) = (anchor.base, anchor.recent);
        let (base_range, _) = span(anchor.k);
        let base_from = w.start(base_range.start);
        let base_to = w.start(base_range.end) - Days::new(1);
        let rows = layout.by_deal.get(&deal.id).map_or(&[][..], Vec::as_slice);
        // 同じ求人に付いているほかの取引のうち、終わった契約（契約が切り替わっただけかを見分ける）。
        let mut earlier: Vec<String> = rows
            .iter()
            .flat_map(|i| base.linked(&records[*i]))
            .filter(|d| d.id != deal.id && !Base::active(d))
            .map(|d| d.id.clone())
            .collect();
        earlier.sort();
        earlier.dedup();
        let own_key = rows
            .first()
            .map(|i| layout.companies[*i].clone())
            .unwrap_or_default();
        let done = actions(input, &layout, deal, &template);
        let start = acted_from(&done);
        let last = done.first().map(|a| a.day);
        let group = group_of(expiry, option, start, anchor.k, input.today);
        let chained = start.is_some() && last != start;
        let after = match (group, start) {
            (Group::Acted, Some(a)) => {
                let days = (input.today - a).num_days().max(0) as u64;
                let expected = b as f64 / (BASE_WEEKS * 7) as f64 * days as f64;
                let chain = if chained {
                    format!(
                        "（公開し直しが続いているので、続きの最初の {} から数えています）",
                        md(a)
                    )
                } else {
                    String::new()
                };
                // 移る先: 3 週を過ぎた日の週に、日付を進めて同じ決まりで欄を決める（減ったと見た時点も同じだけ古くなる）。
                let moved = a + Days::new(ACTED_DAYS + 1);
                let n = ((moved - input.today).num_days().max(0) as u64).div_ceil(7);
                let k = anchor.k + n as usize;
                let gone = format!(
                    "ここまでの応募の数なら、この知らせから外れます（減る前の {:.0}% を超えるか、比べられる {LONG_WEEKS} 週を過ぎるため）",
                    DROP_RATIO * 100.0
                );
                let to = match ahead.and_then(|x| x.get(&n)) {
                    Some(later) => match later.get(&deal.id).copied() {
                        Some("open") => format!("「{}」に移ります", Group::Open.label()),
                        Some("long") => format!("「{}」に移ります", Group::Long.label()),
                        Some("expiring") => format!("「{}」に移ります", Group::Expiring.label()),
                        Some("expired_dropped" | "expired") => {
                            format!("「{}」に移ります", Group::Expired.label())
                        }
                        Some("few") => "「もともと件数が少ない案件（畳んだ欄）」に移ります".into(),
                        _ => gone,
                    },
                    None if k > LONG_WEEKS as usize => gone,
                    None => {
                        let later =
                            group_of(expiry, option, start, k, input.today + Days::new(7 * n));
                        format!("「{}」に移ります", later.label())
                    }
                };
                Some(format!(
                    "{} より後の {days} 日: 応募 {} 件（前の 8 週の調子なら 約 {} 件）{chain}。{} を過ぎても減ったままなら{to}。",
                    md(a),
                    rec.after(a),
                    n1(expected),
                    md(a + Days::new(ACTED_DAYS))
                ))
            }
            _ => None,
        };
        // 手を打っていない・12 週を過ぎた欄に入る理由。
        let reason = match (group, start) {
            (Group::Open | Group::Long, None) => {
                Some("記録の範囲で、求人の本文の変更・公開が無い".to_owned())
            }
            (Group::Open | Group::Long, Some(a)) if chained => Some(format!(
                "{} から出し直しが続き、その日から 3 週を過ぎても減ったまま",
                md(a)
            )),
            (Group::Open | Group::Long, Some(a)) => Some(format!(
                "{} に手を打ってから 3 週を過ぎても減ったまま",
                md(a)
            )),
            _ => None,
        };
        // 比べる前の 8 週から今週までの並び。
        let first = base_range.start;
        let recent = now_recent();
        let mut weeks: Vec<ProactiveWeek> = (first..recent.end)
            .map(|i| ProactiveWeek {
                start: md(w.start(i)),
                n: rec.weekly[i],
                part: if base_range.contains(&i) {
                    "base"
                } else if recent.contains(&i) {
                    "recent"
                } else {
                    "gap"
                }
                .into(),
            })
            .collect();
        let this_week = (input.today > w.recent_to).then(|| rec.after(w.recent_to));
        if let Some(n) = this_week {
            weeks.push(ProactiveWeek {
                start: format!("{}〜", md(w.recent_to + Days::new(1))),
                n: n as u32,
                part: "now".into(),
            });
        }
        let since_i = since(&rec.weekly[first..recent.end], b).map(|i| first + i);
        let since_text = since_i.map(|i| format!("{} の週", md(w.start(i))));
        let (peer_lines, peer_short) = peers(&layout, &counted, rows, records, &own_key, anchor.k);
        let (listings, listings_more) = listing_lines(input, &counted, rows, anchor.k);
        let next = next_action(deal, input.today);
        let expires = expiry
            .filter(|_| matches!(group, Group::Expiring | Group::Expired))
            .map(|d| {
                if d < input.today {
                    format!("{}（過ぎています）", ymd(d))
                } else {
                    format!("{}（あと {} 日）", ymd(d), (d - input.today).num_days())
                }
            });
        let item = ProactiveItem {
            deal_id: deal.id.clone(),
            deal_name: deal.name.clone().unwrap_or_default(),
            deal_url: deal_url(&deal.id),
            company: base.company(deal),
            owner: owner_name(deal),
            row: ProactiveRow {
                counts: format!("{b} → {r}"),
                period: format!("{}〜{}", md(base_from), md(base_to)),
                since: since_text.clone(),
                peer: peer_short,
                last_action: last.map(md),
                no_live: !rows.iter().any(|i| is_live(&records[*i])),
                reason,
                next_action: next.clone(),
                expires: expires.clone(),
            },
            counts: format!(
                "前の 8 週（{}〜{}）{b} 件 → 直近 4 週（{}〜{}）{r} 件（1 週あたり 前の {}）",
                md(base_from),
                md(base_to),
                md(w.recent_from),
                md(w.recent_to),
                ratio(b, r).map_or("—".into(), pct)
            ),
            anchor: (anchor.k > 0).then(|| {
                let mut note = format!(
                    "{} 週前の時点で急に減っていて、今も減ったままです。減る前の 8 週と比べています。",
                    anchor.k
                );
                let left = LONG_WEEKS as usize - anchor.k;
                if left < 4 {
                    note.push_str(&format!(
                        "減る前の週と比べられるのは、あと {left} 週です（{LONG_WEEKS} 週まで）。"
                    ));
                }
                note
            }),
            since: since_text.map(|s| format!("{s}から減った")),
            weeks,
            this_week: this_week.map(|n| {
                format!(
                    "{}〜{} の応募 {n} 件（直近 4 週より後）",
                    md(w.recent_to + Days::new(1)),
                    md(input.today)
                )
            }),
            small: (b <= SMALL_BASE).then(|| "件数が少ないので、偶然のこともあります。".into()),
            peers: peer_lines,
            listings,
            listings_more,
            budget: budget(input, rows),
            last_action: action_text(&done),
            contact: contact_text(input.touches.get(&deal.id), input.mtgs.get(&deal.id).copied()),
            next_action: next,
            after,
            expires,
            stage: matches!(group, Group::Expiring | Group::Expired).then(|| stage_of(deal)),
            earlier,
        };
        let lost = b as f64 / 2.0 - r as f64;
        let touch = input.touches.get(&deal.id);
        detail.push(json!({
            "deal_id": deal.id, "group": format!("{group:?}"), "base": b, "recent": r, "k": anchor.k,
            "last_action": last, "acted_from": start, "expires": expiry,
            "actions": done.iter().map(|a| json!({"day": a.day, "what": a.what, "change": a.change, "again": a.again})).collect::<Vec<_>>(),
            "touch": {"email": touch.and_then(|t| t.email), "call": touch.and_then(|t| t.call),
                      "meeting": touch.and_then(|t| t.meeting), "mtg_sheet": input.mtgs.get(&deal.id)},
            "listing_ids": rows.iter().map(|i| records[*i].id.clone()).collect::<Vec<_>>(),
            "item": serde_json::to_value(&item).unwrap_or_default(),
        }));
        match group {
            Group::Expired => expired.push((
                true,
                past_expiry.unwrap_or(input.today),
                ProactiveExpired {
                    deal_id: deal.id.clone(),
                    owner: item.owner.clone(),
                    deal_name: item.deal_name.clone(),
                    deal_url: item.deal_url.clone(),
                    company: item.company.clone(),
                    expires: ymd(past_expiry.unwrap_or(input.today)),
                    stage: stage_of(deal),
                    counts: now_counts,
                    item: Some(item),
                },
            )),
            Group::Expiring => expiring.push((expiry.unwrap_or(input.today), item)),
            Group::Acted => acted.push((lost, item)),
            Group::Long => long.push((lost, item)),
            Group::Open => open
                .entry(item.owner.clone())
                .or_default()
                .push((lost, item)),
        }
    }
    let by_lost = |a: &(f64, ProactiveItem), b: &(f64, ProactiveItem)| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.deal_id.cmp(&b.1.deal_id))
    };
    let none = |name: &str| name.starts_with('（');
    let mut owners: Vec<ProactiveOwner> = open
        .into_iter()
        .map(|(name, mut items)| {
            items.sort_by(by_lost);
            ProactiveOwner {
                name,
                items: items.into_iter().map(|(_, i)| i).collect(),
            }
        })
        .collect();
    owners.sort_by(|a, b| {
        none(&a.name)
            .cmp(&none(&b.name))
            .then_with(|| a.name.cmp(&b.name))
    });
    acted.sort_by(|a, b| a.1.owner.cmp(&b.1.owner).then_with(|| by_lost(a, b)));
    long.sort_by(|a, b| a.1.owner.cmp(&b.1.owner).then_with(|| by_lost(a, b)));
    expiring.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.deal_id.cmp(&b.1.deal_id)));
    // 満了日が過ぎたままの案件: 応募が急に減った案件を先に、あとは担当・満了日の順。
    expired.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.2.owner.cmp(&b.2.owner))
            .then(a.1.cmp(&b.1))
            .then_with(|| a.2.deal_id.cmp(&b.2.deal_id))
    });
    few.sort_by(|a, b| {
        a.1.owner
            .cmp(&b.1.owner)
            .then(b.0.cmp(&a.0))
            .then_with(|| a.1.deal_id.cmp(&b.1.deal_id))
    });
    let expired_dropped = expired.iter().filter(|e| e.0).count();
    let dropped_n = owners.iter().map(|o| o.items.len()).sum::<usize>()
        + acted.len()
        + expiring.len()
        + long.len()
        + expired_dropped;
    let overall = counted.all().map(|a| {
        format!(
            "全部の案件の応募の記録では、前の 8 週の 1 週あたりを 100% として、直近 4 週は {}。",
            pct(a)
        )
    });
    let mut notes: Vec<String> = vec![
        "応募は HubSpot の応募の記録です（全部の媒体。応募日、無ければ作成日）。媒体の週の数字は「どの求人で減ったか」と予算の確かめにだけ使います。".into(),
        format!("選ぶ決まり（仮）: 前の 8 週に {MIN_BASE_APPS} 件以上あり、直近 4 週の 1 週あたりが前の 8 週の {:.0}% 以下で、全部の案件の落ち方の半分以下。", DROP_RATIO * 100.0),
        format!("一度そうなった案件は、減る前の 8 週と比べ続けます。直近 4 週が減る前の {:.0}% を超えたら外れます。減ってから {FOLLOW_WEEKS} 週を過ぎても減ったままの案件は別の欄に移し、{LONG_WEEKS} 週まで比べます。", DROP_RATIO * 100.0),
        format!("「手を打った」は、直近 {ACTED_DAYS} 日に案件のどれかの求人の本文を変えたか、公開した（求人の状態が「公開中」になった）こと。公開し直しが {ACTED_DAYS} 日以内の間で {CHAIN_MIN} 回以上続くときだけ、続きの最初の日から数えます。"),
        "表の「前の 8 週」の期間は行ごとに違います。減る前の 8 週と比べ続けている案件は、画面の上の期間より前の 8 週です。".into(),
        format!("「満了 30 日以内」は、契約の満了日が {EXPIRY_DAYS} 日以内のこと。HubSpot の満了日が過ぎたままの契約中の案件は、別に並べます（日付を直すと上の欄で見ます）。オプションの契約（「オプション」「満了済オプション」のステージ）は、満了日が過ぎていても正しい値なので、過ぎた満了日を見ずにほかの案件と同じ欄に入れます。"),
        format!("他社との比べは、同じ職種・同じ地方の他社の求人の応募の記録です（同じ会社の求人は入れない）。他社の前の 8 週が {PEER_MIN_BASE} 件に満たなければ、地方を外して職種だけで比べます。"),
        "最後の連絡（メールを含む）は HubSpot の電話・送ったメール・MTG と、録画に記録された MTG（コンサルKPI のシート）の日です。送ったメールのうち、年末年始などの案内と、応募が来たことのお知らせ（返信は除く）は数えません。これから先の予定は数えません。".into(),
        "媒体の週の数字は、媒体ごとの週で数えるため、応募の記録の週と 1〜数日ずれることがあります。".into(),
        "担当は名前の順です。人の成績の順位ではありません。".into(),
    ];
    if unlinked > 0 {
        notes.push(format!("今の契約として結び付いた求人が 1 件も無く、12 週とも応募の記録が無い案件が {unlinked} 件あります（数に入れていません）。"));
    }
    let response = ProactiveResponse {
        status: ProactiveStatus::Ready,
        message: None,
        computed_at: chrono::Utc::now().to_rfc3339(),
        listings_at: base.index.built_at.clone(),
        recent: format!("{}〜{}", md(w.recent_from), md(w.recent_to)),
        base: format!("{}〜{}", md(w.base_from), md(w.recent_from - Days::new(1))),
        checked: deals.len(),
        eligible,
        dropped: dropped_n,
        open: owners,
        acted: acted.into_iter().map(|(_, i)| i).collect(),
        expiring: expiring.into_iter().map(|(_, i)| i).collect(),
        long: long.into_iter().map(|(_, i)| i).collect(),
        expired: expired.into_iter().map(|(_, _, e)| e).collect(),
        few: few.into_iter().map(|(_, f)| f).collect(),
        zero,
        overall,
        notes,
        recent_to: Some(w.recent_to),
    };
    (response, detail)
}

/// 急に減った案件それぞれが、どの欄に出たか（確かめ用。日付を進めた計算と比べる）。
pub(super) fn sections(r: &ProactiveResponse) -> BTreeMap<String, &'static str> {
    let mut out = BTreeMap::new();
    for o in &r.open {
        for i in &o.items {
            out.insert(i.deal_id.clone(), "open");
        }
    }
    for i in &r.acted {
        out.insert(i.deal_id.clone(), "acted");
    }
    for i in &r.expiring {
        out.insert(i.deal_id.clone(), "expiring");
    }
    for i in &r.long {
        out.insert(i.deal_id.clone(), "long");
    }
    for e in &r.expired {
        out.insert(
            e.deal_id.clone(),
            if e.item.is_some() {
                "expired_dropped"
            } else {
                "expired"
            },
        );
    }
    for f in &r.few {
        out.insert(f.deal_id.clone(), "few");
    }
    out
}

// ---------------------------------------------------------------- HubSpot から集めて組み立てる

/// 一通り計算する（HubSpot を読む）。
pub(super) async fn build(service: &JobReadService) -> Result<ProactiveResponse, ToolError> {
    build_inner(service, &[]).await.map(|(r, _)| r)
}
/// 日付を進めて確かめる週の数（応募がこれ以上来ないとして、1〜4 週先にどの欄に出るか）。
const SHIFTS: [u64; 4] = [1, 2, 3, 4];
/// 画面と同じ結果に、確かめ用の明細（急に減った案件すべて）と、日付を 1〜4 週進めた結果を添える。運用者が手元で使う。
pub(crate) async fn build_with_detail(service: &JobReadService) -> Result<Value, ToolError> {
    let (response, detail) = build_inner(service, &SHIFTS).await?;
    Ok(json!({"response": response, "detail": detail}))
}
async fn build_inner(
    service: &JobReadService,
    shifts: &[u64],
) -> Result<(ProactiveResponse, Value), ToolError> {
    // メモリ計測: 応募の記録と求人の週の数字・履歴を読んで、急に減った案件の知らせを作る 1 回。
    let _task = crate::mem_watch::task("job_copy.proactive_build");
    let started = Instant::now();
    let base = Arc::new(Base::load(service).await?);
    let owners = owner_todo::owners(service).await?;
    let today = today();
    // 1 回目: HRハッカー・AirWork の求人のうち、直近 16 週に数字のあるものの週の数字（媒体の週の窓を決める）。
    let since = today - Days::new(7 * PERF_WEEKS);
    let ids: BTreeSet<String> = base
        .index
        .records
        .iter()
        .filter(|r| r.media == "hrh" || r.media == "airwork")
        .filter(|r| is_live(r) || r.perf.as_ref().is_some_and(|p| p.latest_end >= since))
        .map(|r| r.id.clone())
        .collect();
    let mut facts = read::read(service, &ids, &BTreeSet::new()).await?;
    let calendars = calendars(&base, &facts);
    let latest = calendars
        .get("hrh")
        .or_else(|| calendars.values().next())
        .map(|c| c.latest)
        .unwrap_or_else(|| {
            use chrono::Datelike;
            let monday = today - Days::new(u64::from(today.weekday().num_days_from_monday()));
            monday - Days::new(7)
        });
    let windows = Windows::of(latest);
    // HubSpot の応募の記録（追う 12 週の始まりから今日まで）。質問の画面の入れ物は使わない。
    // HubSpot の検索は 1 回 1 万件までなので、6 週ずつ分けて読む（応募の日で分けるので重ならない）。
    let mut apps = vec![];
    let mut from = windows.first;
    while from <= today {
        let to = (from + Days::new(7 * 6 - 1)).min(today);
        apps.extend(applied::days_of(service, from, to).await?);
        from = to + Days::new(1);
    }
    // 急に減った案件と、満了日が過ぎたままの案件を先に決め、急に減った案件の求人だけ履歴を読む。
    let (no_touches, no_mtgs, no_stages) = (HashMap::new(), HashMap::new(), HashMap::new());
    let pick = |windows: Windows, today: NaiveDate| -> (Vec<String>, Vec<String>) {
        let input = Inputs {
            base: &base,
            facts: &facts,
            calendars: &calendars,
            windows,
            apps: &apps,
            today,
            owners: &owners,
            touches: &no_touches,
            mtgs: &no_mtgs,
            stages: &no_stages,
        };
        let layout = layout(&base);
        let counted = count(&input, &layout);
        let empty = DealRecords::empty();
        let mut picked = vec![];
        let mut expired = vec![];
        for d in candidates(&base) {
            let rec = counted.by_deal.get(&d.id).unwrap_or(&empty);
            if anchor(rec, &counted.totals).is_some() {
                picked.push(d.id.clone());
            }
            let past = d
                .assignment
                .contract_expiration_date
                .as_deref()
                .and_then(owner_todo::date)
                .is_some_and(|x| x < today);
            if past && !is_option(d) {
                expired.push(d.id.clone());
            }
        }
        (picked, expired)
    };
    let (mut picked, mut expired) = pick(windows, today);
    // 日付を進めた確かめでも、同じ案件の材料を使う。
    for n in shifts {
        let (p, e) = pick(
            Windows::of(latest + Days::new(7 * n)),
            today + Days::new(7 * n),
        );
        picked.extend(p);
        expired.extend(e);
    }
    picked.sort();
    picked.dedup();
    expired.sort();
    expired.dedup();
    let layout_ids: BTreeSet<String> = {
        let l = layout(&base);
        picked
            .iter()
            .flat_map(|d| l.by_deal.get(d).into_iter().flatten())
            .map(|i| &base.index.records[*i])
            .filter(|r| r.media == "hrh" || r.media == "airwork")
            .map(|r| r.id.clone())
            .collect()
    };
    let history = read::read(service, &layout_ids, &layout_ids).await?;
    facts.extend(history);
    let touches = read::touches(service, &picked, today - Days::new(CONTACT_DAYS))
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = ?e, "proactive touches unavailable");
            HashMap::new()
        });
    // 録画に記録された MTG（コンサルKPI のシート。先読み済みの値だけで、待たない）。
    let mtgs: HashMap<String, NaiveDate> = super::super::deal_board::MeetingData::cached()
        .await
        .last
        .map(|m| {
            m.iter()
                .filter_map(|(id, (held, _))| held.map(|d| (id.clone(), d)))
                .collect()
        })
        .unwrap_or_default();
    let defs = pipelines::load_defs(service).await;
    let stages: HashMap<String, String> = picked
        .iter()
        .chain(&expired)
        .filter_map(|id| {
            let d = base.deal(id)?;
            let (label, _) =
                pipelines::stage_state(&defs, d.pipeline.as_deref(), d.stage.as_deref());
            Some((id.clone(), label?))
        })
        .collect();
    let base2 = base.clone();
    let shifts = shifts.to_vec();
    let result = tokio::task::spawn_blocking(move || {
        let input = |windows: Windows, today: NaiveDate| Inputs {
            base: &base2,
            facts: &facts,
            calendars: &calendars,
            windows,
            apps: &apps,
            today,
            owners: &owners,
            touches: &touches,
            mtgs: &mtgs,
            stages: &stages,
        };
        // 日付を 1〜4 週進めた欄を先に出し、手を打った後の案件の「移る先」に使う。
        let mut ahead: Ahead = HashMap::new();
        for n in SHIFTS {
            let (r, _) = assemble(&input(
                Windows::of(latest + Days::new(7 * n)),
                today + Days::new(7 * n),
            ));
            ahead.insert(n, sections(&r));
        }
        let (response, detail) = assemble_with(&input(windows, today), Some(&ahead));
        let mut shifted = serde_json::Map::new();
        for n in &shifts {
            if let Some(at) = ahead.get(n) {
                shifted.insert(n.to_string(), json!(at));
            }
        }
        let calendars: Value = calendars
            .iter()
            .map(|(m, c)| (m.to_string(), json!({"latest": c.latest, "holes": c.holes})))
            .collect::<serde_json::Map<_, _>>()
            .into();
        let now = json!(sections(&response));
        (
            response,
            json!({"items": detail, "calendars": calendars, "shifted": shifted, "now": now}),
        )
    })
    .await
    .map_err(|_| fail("proactive_worker_failed"))?;
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        checked = result.0.checked,
        dropped = result.0.dropped,
        "proactive drops built"
    );
    Ok(result)
}
fn calendars(base: &Base, facts: &HashMap<String, Facts>) -> HashMap<&'static str, Calendar> {
    let mut out = HashMap::new();
    for media in ["hrh", "airwork"] {
        let weeks = base
            .index
            .records
            .iter()
            .filter(|r| r.media == media)
            .filter_map(|r| facts.get(&r.id))
            .filter(|f| !f.wrong_job)
            .map(|f| &f.weeks);
        if let Some(c) = Calendar::of(weeks) {
            out.insert(media, c);
        }
    }
    out
}

// ---------------------------------------------------------------- 覚えておく

#[derive(Default)]
pub(in crate::handlers::job_copy_live) struct Cache(tokio::sync::Mutex<State>);
#[derive(Default)]
struct State {
    result: Option<(Instant, Arc<ProactiveResponse>)>,
    running: bool,
    failed_at: Option<Instant>,
}
/// 覚えている結果を返す。無い・古いときは裏で作り始める（同時に 1 本）。
pub(crate) async fn current(service: &JobReadService) -> Arc<ProactiveResponse> {
    let mut state = service.proactive.0.lock().await;
    let fresh = state
        .result
        .as_ref()
        .is_some_and(|(at, _)| at.elapsed() < TTL);
    let cooling = state.failed_at.is_some_and(|at| at.elapsed() < RETRY);
    if !fresh && !state.running && !cooling {
        state.running = true;
        let mut worker = service.clone();
        worker.hs = service.hs.background();
        tokio::spawn(async move {
            // 中の計算が落ちても（panic）・時間の上限を超えても、必ず「作成中」を戻す。
            let job = {
                let worker = worker.clone();
                tokio::spawn(async move { build(&worker).await })
            };
            let abort = job.abort_handle();
            let result = match tokio::time::timeout(BUILD_LIMIT, job).await {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => Err(fail("proactive_worker_failed").into()),
                Err(_) => {
                    abort.abort();
                    Err(fail("proactive_timeout").into())
                }
            };
            let mut state = worker.proactive.0.lock().await;
            state.running = false;
            match result {
                Ok(r) => {
                    state.result = Some((Instant::now(), Arc::new(r)));
                    state.failed_at = None;
                }
                Err(ToolError::Preparing) => {
                    state.failed_at = Some(Instant::now() - RETRY + Duration::from_secs(30));
                }
                Err(e) => {
                    tracing::warn!(error = ?e, "proactive drops failed");
                    state.failed_at = Some(Instant::now());
                }
            }
        });
    }
    match &state.result {
        Some((_, r)) => r.clone(),
        None if cooling && !state.running => Arc::new(ProactiveResponse::status(
            ProactiveStatus::Failed,
            Some("作れませんでした。5 分ほど待ってから開き直してください。".into()),
        )),
        None => Arc::new(ProactiveResponse::status(
            ProactiveStatus::Preparing,
            Some("応募の記録と求人の数字を読んでいます。数分かかります。".into()),
        )),
    }
}
