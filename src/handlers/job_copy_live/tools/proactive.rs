//! 応募が急に減った案件の知らせ（テスターだけ）。読むだけで、送らない・書かない。
//!
//! 流れ（数はすべてこのファイルのコードが数える。AI は使わない）:
//! 1. 契約中の納品管理の案件ごとに、HubSpot の応募の記録（全部の媒体。応募日、無ければ作成日）を、
//!    直近 4 週と、その前の 8 週で数える。前の 8 週に 8 件以上あり、直近 4 週の 1 週あたりが前の 8 週の 35% 以下で、
//!    全部の案件の落ち方の半分以下の案件を「急に減った案件」とする。掲載の有無・職種では先に外さない。
//! 2. 急に減った案件を 3 つに分ける: 満了が 30 日以内（過ぎたものも）／直近 21 日に求人を直した・公開した（手を打った後）／
//!    それ以外（手を打っていない）。
//! 3. 1 件に出すのは 5 つ: 応募の数といつから、同じ職種・地域の他社との比べ、どの求人で減ったか（媒体の週の数字はここに使う）、
//!    最後に手を打った日と何をしたか、最後の連絡と次の予定。費用と表示が一緒に減ったときだけ「予算を確かめる」を添える。
//! 4. 前の 8 週が 4〜7 件で直近 0 件の案件は、件数が少ないので別に並べる。12 週とも 0 件の案件は数だけ出す。
//!
//! 「落ちた」とは言い切らず、件数をそのまま見せる。件数が少ないときは、偶然でも起きる割合を 1 行で添える。
//! 人の順位は作らない。担当は名前の順に並べる。決まりの数はすべて下の定数（仮。未合意）。
use super::proactive_read::{self as read, Facts, Touch};
use super::*;
use std::time::Instant;

/// 直近の週の数（比べる窓）と、その前の週の数。
const RECENT_WEEKS: u64 = 4;
const BASE_WEEKS: u64 = 8;
const ALL_WEEKS: usize = (RECENT_WEEKS + BASE_WEEKS) as usize;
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
/// 契約の満了がこの日数以内（過ぎたものも）の案件は、満了の区分に分ける。
const EXPIRY_DAYS: u64 = 30;
/// 同じ職種・地域の他社の、前の 8 週の応募がこの件数に満たなければ、地域を外して職種だけで比べる。
const PEER_MIN_BASE: u64 = 30;
/// 他社と比べる職種・地域の組の数（案件の応募の多い順）。
const PEER_PAIRS: usize = 2;
/// 1 求人 1 週の費用と表示が、ともに前の 8 週のこの割合以下なら「予算を確かめる」を添える。
const BUDGET_RATIO: f64 = 0.5;
/// その費用が、前の 8 週で 1 求人 1 週これ以上あったときだけ（もともと費用をかけていない求人は見ない）。
const MIN_BASE_COST: f64 = 100.0;
/// 前の調子のままでも偶然これくらい減る割合がこれ以上なら、その 1 行を添える。
const CHANCE_SHOW: f64 = 0.02;
/// 最後の連絡を探す日数。
const CONTACT_DAYS: u64 = 120;
/// 1 件に並べる求人の数（それより多ければ数だけ）。
const LISTINGS_SHOWN: usize = 6;
/// 週の数字を読む求人（直近この週数に数字がある）。
const PERF_WEEKS: u64 = 16;
/// 1 回の計算の上限（HubSpot の待ちを含む）。超えたら打ち切って「作れなかった」にする。
const BUILD_LIMIT: Duration = Duration::from_secs(25 * 60);
/// 結果を覚えておく時間と、失敗した後に作り直すまでの時間。
const TTL: Duration = Duration::from_secs(12 * 60 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);

// ---------------------------------------------------------------- 画面に返す形

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProactiveStatus {
    Preparing,
    Ready,
    Failed,
}
/// 案件の求人 1 件の、前の 8 週 → 直近 4 週。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveListing {
    pub(crate) label: String,
    pub(crate) media: String,
    /// 掲載中・終了など（求人の状態）。
    pub(crate) status: String,
    pub(crate) url: String,
    /// HubSpot の応募の記録（前の 8 週 → 直近 4 週）。
    pub(crate) records: String,
    /// 媒体の週の数字（1 求人 1 週あたり、前 → 直近）。数字が無いときはその理由。
    pub(crate) media_line: Option<String>,
}
/// 急に減った案件 1 件。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveItem {
    pub(crate) deal_id: String,
    pub(crate) deal_name: String,
    pub(crate) deal_url: String,
    pub(crate) company: String,
    pub(crate) owner: String,
    /// 応募の数（前の 8 週 → 直近 4 週、1 週あたりの割合）。
    pub(crate) counts: String,
    /// いつから減ったか（週）。
    pub(crate) since: Option<String>,
    /// 12 週の応募の記録（古い順。`ProactiveResponse::weeks` と同じ並び）。
    pub(crate) weekly: Vec<u32>,
    /// 件数が少なく、偶然でも起きうるときの 1 行。
    pub(crate) chance: Option<String>,
    /// 同じ職種・地域の他社との比べ。
    pub(crate) peers: Vec<String>,
    /// どの求人で減ったか。
    pub(crate) listings: Vec<ProactiveListing>,
    /// 並べなかった求人の数（12 週とも応募の記録が 0 件の掲載中の求人と、並べきれなかった求人）。
    pub(crate) listings_more: u32,
    /// 費用と表示が一緒に減ったときだけ。
    pub(crate) budget: Option<String>,
    /// 最後に手を打った日と何をしたか。
    pub(crate) last_action: String,
    /// 最後の連絡（一斉の案内は除く）。
    pub(crate) contact: String,
    /// HubSpot の次のアクションの予定。
    pub(crate) next_action: Option<String>,
    /// 手を打った後の案件: 打った日より後の応募。
    pub(crate) after: Option<String>,
    /// 満了が近い案件: 満了日とステージ。
    pub(crate) expires: Option<String>,
    pub(crate) stage: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveOwner {
    pub(crate) name: String,
    pub(crate) items: Vec<ProactiveItem>,
}
/// 件数が少なく、別に並べる案件（数だけ）。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveFew {
    pub(crate) owner: String,
    pub(crate) deal_name: String,
    pub(crate) deal_url: String,
    pub(crate) company: String,
    pub(crate) counts: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveResponse {
    pub(crate) status: ProactiveStatus,
    pub(crate) message: Option<String>,
    pub(crate) computed_at: String,
    pub(crate) listings_at: String,
    /// 直近 4 週・その前の 8 週。
    pub(crate) recent: String,
    pub(crate) base: String,
    /// 12 週の始まりの日（古い順）。
    pub(crate) weeks: Vec<String>,
    /// 見た案件・前の 8 週に 8 件以上あった案件・急に減った案件。
    pub(crate) checked: usize,
    pub(crate) eligible: usize,
    pub(crate) dropped: usize,
    /// 手を打っていない案件（担当ごと）。
    pub(crate) open: Vec<ProactiveOwner>,
    /// 手を打った後の案件。
    pub(crate) acted: Vec<ProactiveItem>,
    /// 満了が近い案件（過ぎたものも）。
    pub(crate) expiring: Vec<ProactiveItem>,
    /// 前の 8 週が 4〜7 件で直近 0 件の案件。
    pub(crate) few: Vec<ProactiveFew>,
    /// 12 週とも応募が 0 件の案件の数。
    pub(crate) zero: usize,
    /// 全部の案件の落ち方の 1 行。
    pub(crate) overall: Option<String>,
    pub(crate) notes: Vec<String>,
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
            weeks: vec![],
            checked: 0,
            eligible: 0,
            dropped: 0,
            open: vec![],
            acted: vec![],
            expiring: vec![],
            few: vec![],
            zero: 0,
            overall: None,
            notes: vec![],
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
/// 応募の記録を数える 12 週（週の始まりは HRハッカーの週の数字にそろえる）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Windows {
    pub(crate) base_from: NaiveDate,
    pub(crate) recent_from: NaiveDate,
    /// 直近 4 週の最後の日（その日を含む）。
    pub(crate) recent_to: NaiveDate,
}
impl Windows {
    pub(crate) fn of(latest: NaiveDate) -> Self {
        let recent_from = latest - Days::new(7 * (RECENT_WEEKS - 1));
        Self {
            base_from: recent_from - Days::new(7 * BASE_WEEKS),
            recent_from,
            recent_to: latest + Days::new(6),
        }
    }
    /// 12 週の何番目の週か（古い方から 0）。窓の外なら None。
    pub(crate) fn week(&self, day: NaiveDate) -> Option<usize> {
        (day >= self.base_from && day <= self.recent_to)
            .then(|| ((day - self.base_from).num_days() / 7) as usize)
    }
    fn start(&self, i: usize) -> NaiveDate {
        self.base_from + Days::new(7 * i as u64)
    }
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
/// いつから減ったか: 前の 8 週の 1 週あたりより多く来た最後の週の、次の週（12 週の何番目か）。
pub(super) fn since(weekly: &[u32], base: u64) -> Option<usize> {
    let avg = base as f64 / BASE_WEEKS as f64;
    let last = weekly.iter().rposition(|n| f64::from(*n) > avg)?;
    (last + 1 < weekly.len()).then_some(last + 1)
}
/// 前の調子のままでも、偶然これくらい（直近 4 週が `recent` 件以下）に減る確率。
/// 12 週の応募の合計を、週の数で前 8・直近 4 に分けたとき直近に入る数は 2 項分布（p = 4/12）とみなす。
pub(super) fn chance(base: u64, recent: u64) -> f64 {
    let n = base + recent;
    let p = RECENT_WEEKS as f64 / ALL_WEEKS as f64;
    let mut term = (1.0 - p).powi(n as i32); // k = 0
    let mut sum = term;
    for k in 1..=recent {
        term *= (n - k + 1) as f64 / k as f64 * p / (1.0 - p);
        sum += term;
    }
    sum.min(1.0)
}
fn chance_line(base: u64, recent: u64) -> Option<String> {
    let c = chance(base, recent);
    (c >= CHANCE_SHOW).then(|| {
        format!(
            "件数が少ないため、前の調子のままでも偶然これくらい減ることが、{} 件に 1 件ほどあります。",
            (1.0 / c).round().max(2.0) as u64
        )
    })
}

/// 案件ごとの応募の記録（同じ応募は 1 回）。
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct DealRecords {
    pub(crate) weekly: Vec<u32>,
    /// 応募の日（古い順、窓の後ろの今日までを含む）。
    pub(crate) days: Vec<NaiveDate>,
}
impl DealRecords {
    pub(crate) fn base(&self) -> u64 {
        self.weekly[..BASE_WEEKS as usize]
            .iter()
            .map(|n| u64::from(*n))
            .sum()
    }
    pub(crate) fn recent(&self) -> u64 {
        self.weekly[BASE_WEEKS as usize..]
            .iter()
            .map(|n| u64::from(*n))
            .sum()
    }
    fn after(&self, day: NaiveDate) -> usize {
        self.days.iter().filter(|d| **d > day).count()
    }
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
    /// 案件 → 最後の連絡。読めなければ空。
    pub(crate) touches: &'a HashMap<String, Touch>,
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

/// 比べる対象の案件: 契約中の納品管理。
fn candidates(base: &Base) -> Vec<&Deal> {
    base.index
        .deals
        .iter()
        .filter(|d| Base::active(d) && is_delivery(d.pipeline.as_deref()))
        .collect()
}

/// 求人ごとの前の 8 週・直近 4 週の応募の数と、案件ごとの応募の記録。
pub(super) struct Counted {
    pub(crate) by_listing: HashMap<String, (u64, u64)>,
    pub(crate) by_deal: HashMap<String, DealRecords>,
    /// 全部の案件の落ち方（直近 4 週の 1 週あたり ÷ 前の 8 週の 1 週あたり）。
    pub(crate) all: Option<f64>,
}
pub(super) fn count(input: &Inputs, layout: &Layout) -> Counted {
    let w = input.windows;
    let mut by_listing: HashMap<String, (u64, u64)> = HashMap::new();
    let mut by_deal: HashMap<String, DealRecords> = HashMap::new();
    let (mut all_base, mut all_recent) = (0u64, 0u64);
    for (day, listings) in input.apps {
        let week = w.week(*day);
        match week {
            Some(i) if i < BASE_WEEKS as usize => all_base += 1,
            Some(_) => all_recent += 1,
            None => {}
        }
        if let Some(i) = week {
            for l in listings {
                let e = by_listing.entry(l.clone()).or_default();
                if i < BASE_WEEKS as usize {
                    e.0 += 1;
                } else {
                    e.1 += 1;
                }
            }
        }
        let deals: BTreeSet<&String> = listings
            .iter()
            .filter_map(|l| layout.deal_of.get(l))
            .collect();
        for deal in deals {
            let r = by_deal.entry(deal.clone()).or_insert_with(|| DealRecords {
                weekly: vec![0; ALL_WEEKS],
                days: vec![],
            });
            if *day >= w.base_from {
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
        all: ratio(all_base, all_recent),
    }
}

/// 案件の求人で、本文を変えた・公開した日と、何をしたか（新しい順）。
/// 公開した日は、求人の状態（`kyuujin_status`）の履歴で「公開中」になった日。
pub(super) fn actions(input: &Inputs, layout: &Layout, deal: &Deal) -> Vec<(NaiveDate, String)> {
    let rows = layout.by_deal.get(&deal.id).map_or(&[][..], Vec::as_slice);
    let row = |i: usize| &input.base.index.records[i];
    let facts = |i: usize| input.facts.get(&row(i).id);
    let mut done: Vec<(NaiveDate, String)> = vec![];
    for &i in rows {
        let Some(f) = facts(i) else { continue };
        for c in &f.changes {
            done.push((c.day, c.kind.did().to_owned()));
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
            done.push((
                d,
                if again {
                    "求人を公開し直した"
                } else {
                    "求人を公開した"
                }
                .into(),
            ));
        }
    }
    done.sort();
    done.dedup();
    done.reverse();
    done
}
fn action_text(done: &[(NaiveDate, String)]) -> String {
    let Some((last, _)) = done.first() else {
        return "記録に残る範囲（HRハッカーは 10/9 から、AirWork は 11 月下旬から）で、求人の本文の変更・公開は無い。".into();
    };
    let what: Vec<String> = done
        .iter()
        .take(3)
        .map(|(d, t)| format!("{} {t}", md(*d)))
        .collect();
    format!("{}（最後は {}）", what.join("・"), md(*last))
}
fn contact_text(t: Option<&Touch>) -> String {
    let mut parts: Vec<(NaiveDate, &str)> = vec![];
    if let Some(t) = t {
        for (d, label) in [
            (t.call, "電話"),
            (t.email, "送ったメール"),
            (t.meeting, "MTG"),
        ] {
            if let Some(d) = d {
                parts.push((d, label));
            }
        }
    }
    if parts.is_empty() {
        return format!(
            "直近 {CONTACT_DAYS} 日の HubSpot に、電話・送ったメール・MTG の記録が無い（一斉の案内は除く）。"
        );
    }
    parts.sort_by(|a, b| b.0.cmp(&a.0));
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
fn peers(
    input: &Inputs,
    layout: &Layout,
    counted: &Counted,
    rows: &[usize],
    own_key: &str,
) -> Vec<String> {
    let records = &input.base.index.records;
    let n = |i: usize| {
        counted
            .by_listing
            .get(&records[i].id)
            .copied()
            .unwrap_or((0, 0))
    };
    // 案件の職種・地域の組（前の 8 週の応募の多い順。無ければ掲載中の求人の組）。
    let mut pairs: BTreeMap<(String, Option<&'static str>), u64> = BTreeMap::new();
    for &i in rows {
        if let Some(k) = &layout.kinds[i] {
            *pairs.entry((k.clone(), layout.regions[i])).or_default() += n(i).0;
        }
    }
    let mut pairs: Vec<((String, Option<&'static str>), u64)> = pairs.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if pairs.is_empty() {
        return vec!["求人の職種が今の区分で分けられないため、他社と比べていません。".into()];
    }
    let sum = |kind: &str, region: Option<&'static str>| -> (u64, u64) {
        let mut s = (0, 0);
        for (i, k) in layout.kinds.iter().enumerate() {
            if k.as_deref() != Some(kind)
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
            Some(x) => format!(
                "{label}の他社 {}（前の 8 週 {} 件 → 直近 4 週 {} 件）",
                pct(x),
                comma(b),
                comma(r)
            ),
            None => format!("{label}の他社は応募が少なく（前の 8 週 {b} 件）、比べていません"),
        });
    }
    out
}

/// どの求人で減ったか（応募の記録と、媒体の週の数字）。
fn listing_lines(
    input: &Inputs,
    counted: &Counted,
    rows: &[usize],
) -> (Vec<ProactiveListing>, u32) {
    let records = &input.base.index.records;
    let mut list: Vec<(i64, bool, usize)> = rows
        .iter()
        .filter_map(|&i| {
            let (b, r) = counted
                .by_listing
                .get(&records[i].id)
                .copied()
                .unwrap_or((0, 0));
            let live = is_live(&records[i]);
            (b + r > 0).then_some((b as i64 - 2 * r as i64, live, i))
        })
        .collect();
    list.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    // 並べない求人: 12 週とも応募の記録が 0 件の掲載中の求人と、並べきれなかった求人。
    let quiet = rows
        .iter()
        .filter(|&&i| {
            is_live(&records[i])
                && counted
                    .by_listing
                    .get(&records[i].id)
                    .is_none_or(|(b, r)| b + r == 0)
        })
        .count();
    let more = (list.len().saturating_sub(LISTINGS_SHOWN) + quiet) as u32;
    let lines = list
        .iter()
        .take(LISTINGS_SHOWN)
        .map(|&(_, _, i)| {
            let row = &records[i];
            let (b, r) = counted.by_listing.get(&row.id).copied().unwrap_or((0, 0));
            ProactiveListing {
                label: row
                    .title
                    .clone()
                    .or_else(|| occupation::label(row).map(str::to_owned))
                    .unwrap_or_else(|| "（求人名なし）".into()),
                media: applied::media_label(&row.media).into(),
                status: row
                    .publication_status
                    .clone()
                    .unwrap_or_else(|| "（状態なし）".into()),
                url: listing_url(&row.id),
                records: format!("{b} 件 → {r} 件"),
                media_line: media_line(input, row),
            }
        })
        .collect();
    (lines, more)
}
fn media_line(input: &Inputs, row: &Listing) -> Option<String> {
    let media: &str = &row.media;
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
                .map_or("—".into(), |v| format!("{}", comma(v.round() as u64)))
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
/// 費用と表示が一緒に減ったか（媒体ごと、案件の求人すべての 1 求人 1 週あたり。掲載を終えた求人も前の 8 週に入れる）。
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
            match health(row, Some(f), cal) {
                Health::Usable => {
                    r.add(&cal.sum(f, cal.recent()));
                    b.add(&cal.sum(f, cal.base()));
                }
                Health::Off => b.add(&cal.sum(f, cal.base())),
                _ => {}
            }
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
                "{}: 案件の求人の 1 求人 1 週あたりの費用 {} → {} 円、表示 {} → {} 回と、一緒に減っています",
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
}

pub(super) fn assemble(input: &Inputs) -> (ProactiveResponse, Vec<Value>) {
    let base = input.base;
    let layout = layout(base);
    let counted = count(input, &layout);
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
    let empty = DealRecords {
        weekly: vec![0; ALL_WEEKS],
        days: vec![],
    };
    let deals = candidates(base);
    let mut eligible = 0;
    let mut zero = 0;
    let mut unlinked = 0;
    let mut few: Vec<(u64, ProactiveFew)> = vec![];
    let mut open: BTreeMap<String, Vec<(f64, ProactiveItem)>> = BTreeMap::new();
    let mut acted: Vec<(f64, ProactiveItem)> = vec![];
    let mut expiring: Vec<(NaiveDate, ProactiveItem)> = vec![];
    let mut detail: Vec<Value> = vec![];
    for deal in &deals {
        let rec = counted.by_deal.get(&deal.id).unwrap_or(&empty);
        let (b, r) = (rec.base(), rec.recent());
        if b >= MIN_BASE_APPS {
            eligible += 1;
        }
        let counts = format!("前の 8 週 {b} 件 → 直近 4 週 {r} 件");
        if b == 0 && r == 0 {
            if layout.by_deal.contains_key(&deal.id) {
                zero += 1;
            } else {
                unlinked += 1;
            }
            continue;
        }
        if (FEW_MIN..MIN_BASE_APPS).contains(&b) && r == 0 {
            few.push((
                b,
                ProactiveFew {
                    owner: owner_name(deal),
                    deal_name: deal.name.clone().unwrap_or_default(),
                    deal_url: deal_url(&deal.id),
                    company: base.company(deal),
                    counts,
                },
            ));
            continue;
        }
        if !dropped(b, r, counted.all) {
            continue;
        }
        let rows = layout.by_deal.get(&deal.id).map_or(&[][..], Vec::as_slice);
        let own_key = rows
            .first()
            .map(|i| layout.companies[*i].clone())
            .unwrap_or_default();
        let done = actions(input, &layout, deal);
        let last = done.first().map(|(d, _)| *d);
        let expires = deal
            .assignment
            .contract_expiration_date
            .as_deref()
            .and_then(owner_todo::date)
            .filter(|d| *d <= input.today + Days::new(EXPIRY_DAYS));
        let group = if expires.is_some() {
            Group::Expiring
        } else if last.is_some_and(|d| d + Days::new(ACTED_DAYS) >= input.today) {
            Group::Acted
        } else {
            Group::Open
        };
        let after = match (group, last) {
            (Group::Acted, Some(a)) => {
                let days = (input.today - a).num_days().max(0) as u64;
                let expected = b as f64 / (BASE_WEEKS * 7) as f64 * days as f64;
                Some(format!(
                    "{} より後の {days} 日: 応募 {} 件（前の 8 週の調子なら 約 {} 件）。{} を過ぎても減ったままなら「手を打っていない案件」に移ります。",
                    md(a),
                    rec.after(a),
                    n1(expected),
                    md(a + Days::new(ACTED_DAYS))
                ))
            }
            _ => None,
        };
        let (listings, listings_more) = listing_lines(input, &counted, rows);
        let item = ProactiveItem {
            deal_id: deal.id.clone(),
            deal_name: deal.name.clone().unwrap_or_default(),
            deal_url: deal_url(&deal.id),
            company: base.company(deal),
            owner: owner_name(deal),
            counts: format!(
                "{counts}（1 週あたり 前の {}）",
                ratio(b, r).map_or("—".into(), pct)
            ),
            since: since(&rec.weekly, b).map(|i| format!("{} の週から減った", md(w.start(i)))),
            weekly: rec.weekly.clone(),
            chance: chance_line(b, r),
            peers: peers(input, &layout, &counted, rows, &own_key),
            listings,
            listings_more,
            budget: budget(input, rows),
            last_action: action_text(&done),
            contact: contact_text(input.touches.get(&deal.id)),
            next_action: next_action(deal, input.today),
            after,
            expires: expires.map(|d| {
                if d < input.today {
                    format!("{}（過ぎています）", d.format("%Y/%m/%d"))
                } else {
                    format!(
                        "{}（あと {} 日）",
                        d.format("%Y/%m/%d"),
                        (d - input.today).num_days()
                    )
                }
            }),
            stage: (group == Group::Expiring).then(|| {
                input
                    .stages
                    .get(&deal.id)
                    .cloned()
                    .unwrap_or_else(|| "（ステージが分からない）".into())
            }),
        };
        let lost = b as f64 / 2.0 - r as f64;
        detail.push(json!({
            "deal_id": deal.id, "group": format!("{group:?}"), "base": b, "recent": r,
            "last_action": last, "expires": expires, "item": serde_json::to_value(&item).unwrap_or_default(),
        }));
        match group {
            Group::Expiring => expiring.push((expires.unwrap_or(input.today), item)),
            Group::Acted => acted.push((lost, item)),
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
        let none = |g: &ProactiveOwner| g.name.starts_with('（');
        none(a).cmp(&none(b)).then_with(|| a.name.cmp(&b.name))
    });
    acted.sort_by(|a, b| a.1.owner.cmp(&b.1.owner).then_with(|| by_lost(a, b)));
    expiring.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.deal_id.cmp(&b.1.deal_id)));
    few.sort_by(|a, b| {
        a.1.owner
            .cmp(&b.1.owner)
            .then(b.0.cmp(&a.0))
            .then_with(|| a.1.deal_url.cmp(&b.1.deal_url))
    });
    let dropped_n =
        owners.iter().map(|o| o.items.len()).sum::<usize>() + acted.len() + expiring.len();
    let overall = counted.all.map(|a| {
        format!(
            "全部の案件の応募の記録では、前の 8 週の 1 週あたりを 100% として、直近 4 週は {}。",
            pct(a)
        )
    });
    let mut notes: Vec<String> = vec![
        "応募は HubSpot の応募の記録です（全部の媒体。応募日、無ければ作成日）。媒体の週の数字は「どの求人で減ったか」にだけ使います。".into(),
        format!("選ぶ決まり（仮）: 前の 8 週に {MIN_BASE_APPS} 件以上あり、直近 4 週の 1 週あたりが前の 8 週の {:.0}% 以下で、全部の案件の落ち方の半分以下。", DROP_RATIO * 100.0),
        format!("「手を打った」は、直近 {ACTED_DAYS} 日に案件のどれかの求人の本文を変えたか、公開した（求人の状態が「公開中」になった）こと。"),
        format!("「満了が近い」は、契約の満了日が {EXPIRY_DAYS} 日以内か、過ぎていること。"),
        format!("他社との比べは、同じ職種・同じ地方の他社の求人の応募の記録です（同じ会社の求人は入れない）。他社の前の 8 週が {PEER_MIN_BASE} 件に満たなければ、地方を外して職種だけで比べます。"),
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
        weeks: (0..ALL_WEEKS).map(|i| md(w.start(i))).collect(),
        checked: deals.len(),
        eligible,
        dropped: dropped_n,
        open: owners,
        acted: acted.into_iter().map(|(_, i)| i).collect(),
        expiring: expiring.into_iter().map(|(_, i)| i).collect(),
        few: few.into_iter().map(|(_, f)| f).collect(),
        zero,
        overall,
        notes,
    };
    (response, detail)
}

// ---------------------------------------------------------------- HubSpot から集めて組み立てる

/// 一通り計算する（HubSpot を読む）。
pub(super) async fn build(service: &JobReadService) -> Result<ProactiveResponse, ToolError> {
    build_inner(service).await.map(|(r, _)| r)
}
/// 画面と同じ結果に、確かめ用の明細（急に減った案件すべて）を添える。運用者が手元で使う。
pub(crate) async fn build_with_detail(service: &JobReadService) -> Result<Value, ToolError> {
    let (response, detail) = build_inner(service).await?;
    Ok(json!({"response": response, "detail": detail}))
}
async fn build_inner(service: &JobReadService) -> Result<(ProactiveResponse, Value), ToolError> {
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
    // HubSpot の応募の記録（12 週の始まりから今日まで）。質問の画面の入れ物は使わない。
    let apps = applied::days_of(service, windows.base_from, today).await?;
    // 急に減った案件を先に決め、その案件の求人だけ履歴を読む。
    let picked: Vec<String> = {
        let (no_touches, no_stages) = (HashMap::new(), HashMap::new());
        let input = Inputs {
            base: &base,
            facts: &facts,
            calendars: &calendars,
            windows,
            apps: &apps,
            today,
            owners: &owners,
            touches: &no_touches,
            stages: &no_stages,
        };
        let layout = layout(&base);
        let counted = count(&input, &layout);
        candidates(&base)
            .iter()
            .filter(|d| {
                counted
                    .by_deal
                    .get(&d.id)
                    .is_some_and(|r| dropped(r.base(), r.recent(), counted.all))
            })
            .map(|d| d.id.clone())
            .collect()
    };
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
    let defs = pipelines::load_defs(service).await;
    let stages: HashMap<String, String> = picked
        .iter()
        .filter_map(|id| {
            let d = base.deal(id)?;
            let (label, _) =
                pipelines::stage_state(&defs, d.pipeline.as_deref(), d.stage.as_deref());
            Some((id.clone(), label?))
        })
        .collect();
    let base2 = base.clone();
    let result = tokio::task::spawn_blocking(move || {
        let (response, detail) = assemble(&Inputs {
            base: &base2,
            facts: &facts,
            calendars: &calendars,
            windows,
            apps: &apps,
            today,
            owners: &owners,
            touches: &touches,
            stages: &stages,
        });
        let calendars: Value = calendars
            .iter()
            .map(|(m, c)| (m.to_string(), json!({"latest": c.latest, "holes": c.holes})))
            .collect::<serde_json::Map<_, _>>()
            .into();
        (response, json!({"items": detail, "calendars": calendars}))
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
