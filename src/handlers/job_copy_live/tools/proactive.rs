//! 成績が芳しくない案件に、先に提案を出す（担当ごとに 3 件まで）。読むだけで、送らない・書かない。
//!
//! 流れ（数はすべてこのファイルのコードが数える。AI は使わない）:
//! 1. 契約中の納品管理の案件ごとに、`similar` と同じ決まりで「近い他社の求人」を選ぶ。
//! 2. 求人の週の数字を HubSpot から読み（`proactive_read`）、直近 4 週の「1 求人 4 週あたりの応募」を、
//!    同じ 4 週の近い他社（応募が最多の 1 社を除いた全体の値）と比べる。半分以下で、1 件以上足りない案件を選ぶ。
//! 3. 記録の穴で低く見えているだけの案件は除き、理由ごとに数を出す（数字が無い・結び付けの誤り・取得の止まった週・
//!    掲載を切り替えた直後・応募の記録の方が多い）。
//! 4. 直近 21 日に本文を変えた・求人を出した案件は「手を打った直後」として提案しない。
//! 5. 提案は 1 つ。根拠は 2 種類だけ:
//!    - 近い他社が本文を変えた後に応募が増えたか。変えていない同じ職種の他社と、同じ週どうしで比べる（差の差）。
//!      件数・会社数が足りない、増え方が小さいときは使わない。
//!    - 近い他社との数字の比べ（表示・クリック・応募・費用・給与）。変えて増えたかは確かめていない、と書く。
//!    どちらも足りなければ「理由は分からない」。
//!
//! 人の順位は作らない。担当は名前の順に並べ、案件の並びは「足りない応募の数」の順。
//! 決まりの数はすべて下の定数（仮。未合意）。
use super::proactive_read::{self as read, Change, ChangeKind, Facts, Week};
use super::*;
use std::time::Instant;

/// 直近の週の数（比べる窓）。
const RECENT_WEEKS: i64 = 4;
/// その前の、比べる週の数。
const BASE_WEEKS: i64 = 8;
/// 直近 4 週に、少なくともこの数の「求人 × 週」（表示のあった週）が無ければ判断しない。
const MIN_LISTING_WEEKS: u32 = 4;
/// 近い他社の会社の数（直近 4 週に表示が 2 週以上あった会社）。
const MIN_POOL_COMPANIES: usize = 5;
/// 近い他社の値がこれ未満なら、みな少ない時期とみて選ばない（1 求人 4 週あたりの応募）。
const MIN_POOL_RATE: f64 = 0.2;
/// 近い他社の値に対する割合がこれ以下なら「芳しくない」。
const LOW_RATIO: f64 = 0.5;
/// 足りない応募（近い他社並みなら来ていた数 − 実際の数）がこれ未満なら選ばない。
const MIN_SHORTFALL: f64 = 1.0;
/// 新しく出した求人の分が、直近 4 週の「求人 × 週」のこの割合以上なら「切り替えた直後」。
const SWITCH_SHARE: f64 = 0.5;
/// 同じ案件のほかの媒体の求人に、直近 4 週の応募の記録がこの数以上あれば、案件としては低いと言えない。
const OTHER_MEDIA_APPS: u64 = 2;
/// 直近の接触（MTG・送ったメール）を見る日数。
const TOUCH_DAYS: u64 = 14;
/// 手を打った直後とみなす日数。
const ACTED_DAYS: u64 = 21;
/// 担当ごとに出す案件の数。
const PER_OWNER: usize = 3;
/// 変えた後の効果: 件数・会社数・差の差（1 求人 4 週あたり）・増えた件の割合の下限。
const MIN_EVENTS: usize = 5;
const MIN_EVENT_COMPANIES: usize = 3;
const MIN_LIFT: f64 = 0.5;
const MIN_POSITIVE_SHARE: f64 = 0.6;
/// 変えた求人そのものの増え方の下限（1 求人 4 週あたり）。比べる相手が減っただけのものは使わない。
const MIN_GAIN: f64 = 0.3;
/// 比べる相手（同じ週に何も変えていない求人）の数の下限。
const MIN_CONTROLS: usize = 5;
/// 変えた前後の窓で、数字のある週がこの数以上ある求人だけを使う。
const MIN_WINDOW_WEEKS: usize = 3;
/// 数字の比べ: この割合以下を「低い」とする。
const FUNNEL_LOW: f64 = 0.5;
const CTR_LOW: f64 = 0.6;
/// 数字の比べに要る量。
const MIN_IMPRESSIONS: u64 = 1000;
const MIN_CLICKS: u64 = 40;
const MIN_POOL_IMPRESSIONS: u64 = 5000;
/// 給与を上げる提案は、近い他社の真ん中よりこの割合以上低いときだけ。
const PAY_BELOW: f64 = 0.95;
/// 結果を覚える時間。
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GroundKind {
    /// 近い他社が変えた後に応募が増えた（変えていない他社と同じ週で比べた）。
    ChangeEffect,
    /// 近い他社との数字の比べ。変えて増えたかは確かめていない。
    Numbers,
    /// 根拠が無い。
    None,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveLink {
    pub(crate) label: String,
    pub(crate) url: String,
}
/// 根拠に挙げる、近い他社の求人 1 件。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveExample {
    pub(crate) company: String,
    pub(crate) url: String,
    pub(crate) did: String,
    pub(crate) day: String,
    /// 変える前・後の 4 週の応募（1 求人あたり）。
    pub(crate) before: f64,
    pub(crate) after: f64,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveCard {
    pub(crate) deal_id: String,
    pub(crate) deal_name: String,
    pub(crate) deal_url: String,
    pub(crate) company: String,
    pub(crate) occupation: String,
    pub(crate) media: String,
    /// なぜこの案件か（数字と、いつから）。
    pub(crate) why: Vec<String>,
    /// いつから（画面の見出し用の短い文）。
    pub(crate) since: String,
    /// 足りない応募の数（近い他社並みなら来ていた数 − 実際の数、直近 4 週）。
    pub(crate) shortfall: f64,
    /// 何をするとよいか。無ければ `unknown` に理由。
    pub(crate) action: Option<String>,
    pub(crate) unknown: Option<String>,
    pub(crate) ground_kind: GroundKind,
    pub(crate) grounds: Vec<String>,
    pub(crate) examples: Vec<ProactiveExample>,
    /// この案件の求人（直近 4 週に数えたもの）。
    pub(crate) listings: Vec<ProactiveLink>,
    /// HubSpot に入っている次のアクションの予定（あれば）。
    pub(crate) next_action: Option<String>,
    /// 直近 14 日の MTG・送ったメールの最後の日（あれば）。
    pub(crate) recent_touch: Option<String>,
    pub(crate) notes: Vec<String>,
}
/// 手を打った直後のため、提案しなかった案件。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveWaiting {
    pub(crate) deal_name: String,
    pub(crate) deal_url: String,
    pub(crate) company: String,
    pub(crate) what: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveOwner {
    pub(crate) name: String,
    pub(crate) cards: Vec<ProactiveCard>,
    pub(crate) waiting: Vec<ProactiveWaiting>,
}
/// 除いた・判断しなかった案件の数（理由ごと）。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveExcluded {
    pub(crate) reason: String,
    pub(crate) deals: usize,
    /// 求人の単位で数えたもの（無ければ 0）。
    pub(crate) listings: usize,
    pub(crate) note: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct ProactiveResponse {
    pub(crate) status: ProactiveStatus,
    pub(crate) message: Option<String>,
    pub(crate) computed_at: String,
    pub(crate) listings_at: String,
    /// 直近 4 週・その前の 8 週（HRハッカー → Indeed の週）。
    pub(crate) recent: String,
    pub(crate) base: String,
    /// 見た案件・選んだ案件・出した案件・手を打った直後の案件。
    pub(crate) checked: usize,
    pub(crate) flagged: usize,
    pub(crate) shown: usize,
    pub(crate) waiting: usize,
    pub(crate) excluded: Vec<ProactiveExcluded>,
    pub(crate) owners: Vec<ProactiveOwner>,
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
            checked: 0,
            flagged: 0,
            shown: 0,
            waiting: 0,
            excluded: vec![],
            owners: vec![],
            notes: vec![],
        }
    }
}

// ---------------------------------------------------------------- 週の窓

/// 媒体ごとの週の窓。`latest` は数字のそろった最後の週の始まり（月曜）。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Calendar {
    pub(crate) latest: NaiveDate,
    /// 数字の無い週（取り込みが止まった週）。直近 16 週の中だけ。
    pub(crate) holes: BTreeSet<NaiveDate>,
}
impl Calendar {
    /// 求人ごとの週の数字から作る。数字のある求人が、直近 16 週の一番多い週の半分以上ある最後の週を「最後の週」、
    /// 3 割未満の週を「数字の無い週」とする。
    pub(crate) fn of<'a>(
        weeks: impl Iterator<Item = &'a BTreeMap<NaiveDate, Week>>,
    ) -> Option<Self> {
        let mut counts: BTreeMap<NaiveDate, usize> = BTreeMap::new();
        for w in weeks {
            for day in w.keys() {
                *counts.entry(*day).or_default() += 1;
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
        (
            self.latest - Days::new(7 * (RECENT_WEEKS as u64 - 1)),
            self.latest,
        )
    }
    pub(crate) fn base(&self) -> (NaiveDate, NaiveDate) {
        let (from, _) = self.recent();
        (from - Days::new(7 * BASE_WEEKS as u64), from - Days::new(7))
    }
    fn has_hole(&self, (from, to): (NaiveDate, NaiveDate)) -> bool {
        self.holes.iter().any(|d| *d >= from && *d <= to)
    }
}
fn week_of(day: NaiveDate) -> NaiveDate {
    use chrono::Datelike;
    day - Days::new(u64::from(day.weekday().num_days_from_monday()))
}
fn md(day: NaiveDate) -> String {
    day.format("%-m/%-d").to_string()
}
fn range_label((from, to): (NaiveDate, NaiveDate)) -> String {
    format!("{}〜{}", md(from), md(to + Days::new(6)))
}

// ---------------------------------------------------------------- 求人の数え方

/// 求人 1 件の、窓の中の合計。最初の週（出し始めで数字が跳ねる）は数えない。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sum {
    pub(crate) weeks: u32,
    pub(crate) impressions: u64,
    pub(crate) clicks: u64,
    pub(crate) apps: u64,
    pub(crate) cost: u64,
}
impl Sum {
    fn add(&mut self, o: &Sum) {
        self.weeks += o.weeks;
        self.impressions += o.impressions;
        self.clicks += o.clicks;
        self.apps += o.apps;
        self.cost += o.cost;
    }
    /// 1 求人 4 週あたりの応募。
    pub(crate) fn rate(&self) -> Option<f64> {
        (self.weeks > 0).then(|| self.apps as f64 / f64::from(self.weeks) * 4.0)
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
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
fn n2(v: f64) -> String {
    format!("{:.2}", round2(v))
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
fn pct(a: u64, b: u64) -> Option<f64> {
    (b > 0).then(|| a as f64 / b as f64 * 100.0)
}
fn comma(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 求人の状態の見分け（記録の穴を数えるため）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Health {
    Usable,
    /// 掲載中なのに週の数字が 1 つも無い（紐付け漏れの疑い）。
    NoData,
    /// 週の数字の求人番号が違う（結び付けの誤り）。
    WrongJob,
    /// 掲載中なのに、最後の週まで数字が来ていない（取得が止まった）。
    Stale,
    /// 掲載していない（終わった・出す前）で、直近 4 週に数字も無い。
    Off,
}
pub(super) fn health(row: &Listing, facts: Option<&Facts>, cal: &Calendar) -> Health {
    let live = row.publication_status.as_deref() == Some("掲載中");
    let Some(f) = facts else {
        return if live { Health::NoData } else { Health::Off };
    };
    if f.wrong_job {
        return Health::WrongJob;
    }
    let (from, _) = cal.recent();
    let last = f.weeks.keys().next_back().copied();
    match last {
        None if live => Health::NoData,
        None => Health::Off,
        Some(d) if d >= from && (d >= cal.latest || !live) => Health::Usable,
        Some(_) if live => Health::Stale,
        Some(_) => Health::Off,
    }
}

// ---------------------------------------------------------------- 案件ごとの見立て

/// 除く・判断しない理由。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Skip {
    NoData,
    WrongJob,
    Stale,
    Hole,
    Switched,
    RecordGap,
    OtherMedia,
    Few,
    NoPool,
    PoolLow,
    NotComparable,
    NotListed,
}
impl Skip {
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Skip::NoData => ("週の数字が無い", "掲載中の求人に週の数字が 1 つも無い（求人と数字の結び付け漏れの疑い）。"),
            Skip::WrongJob => ("数字の求人番号が違う", "週の数字に書かれた求人番号が、求人の番号と違う（結び付けの誤り）。"),
            Skip::Stale => ("取得の止まった週", "掲載中なのに、最後の週の数字が来ていない（取り込みが止まっている）。"),
            Skip::Hole => ("数字の無い週", "比べる 4 週か、その前の 8 週に、媒体全体で数字の無い週がある。"),
            Skip::Switched => ("掲載を切り替えた直後", "近い他社より低いが、直近 4 週の半分以上が新しく出した求人（番号を変えた出し直しを含む）の数字。"),
            Skip::RecordGap => ("応募の記録の方が多い", "媒体の週の数字では近い他社より低いが、HubSpot の応募の記録で数え直すと近い他社並み（媒体の数字の穴の疑い）。"),
            Skip::OtherMedia => ("ほかの媒体で応募が来ている", "この媒体の数字は近い他社より低いが、同じ案件のほかの媒体の求人に、直近 4 週の応募の記録が 2 件以上ある。"),
            Skip::Few => ("求人が少なく判断しない", "直近 4 週の「求人 × 週」が 4 未満。"),
            Skip::NoPool => ("近い他社が足りず判断しない", "直近 4 週に数字のある近い他社が 5 社未満。"),
            Skip::PoolLow => ("近い他社もみな少ない", "近い他社の値（最多の 1 社を除いた全体）が 1 求人 4 週あたり 0.2 件未満で、低いとは言えない。"),
            Skip::NotComparable => ("職種が分からず比べない", "求人の職種が今の区分で分けられない、または比べる求人が無い。"),
            Skip::NotListed => ("HRハッカー・AirWork の掲載が無い", "HRハッカー・AirWork の求人が無いか、掲載中の求人も直近 4 週の数字も無い。"),
        }
    }
    /// 記録の穴（低く見えているだけ）か。
    fn is_hole(self) -> bool {
        matches!(
            self,
            Skip::NoData
                | Skip::WrongJob
                | Skip::Stale
                | Skip::Hole
                | Skip::Switched
                | Skip::RecordGap
                | Skip::OtherMedia
        )
    }
}

/// 1 案件の見立て。
#[derive(Clone, Debug)]
pub(super) struct Eval<'a> {
    pub(crate) deal: &'a Deal,
    pub(crate) media: &'static str,
    pub(crate) kind: String,
    /// 数えた求人（索引の位置）。
    pub(crate) own: Vec<usize>,
    pub(crate) pool: Vec<usize>,
    pub(crate) recent: Sum,
    pub(crate) base: Sum,
    pub(crate) pool_rate: f64,
    pub(crate) pool_base_rate: Option<f64>,
    pub(crate) pool_companies: usize,
    pub(crate) shortfall: f64,
    /// 媒体の数字に無い、HubSpot の応募の記録（直近 4 週）。
    pub(crate) records: Option<u64>,
}
pub(super) enum Verdict<'a> {
    Flag(Eval<'a>),
    Fine,
    Skip(Skip, usize),
}

/// `similar` で選んだ近い他社と、この案件の求人。
pub(super) struct Unit<'a> {
    pub(crate) deal: &'a Deal,
    pub(crate) media: &'static str,
    pub(crate) kind: String,
    pub(crate) pool: Vec<usize>,
}

pub(super) struct Ctx<'a> {
    pub(crate) base: &'a Base,
    pub(crate) facts: &'a HashMap<String, Facts>,
    pub(crate) calendars: &'a HashMap<&'static str, Calendar>,
    /// 求人 → 直近 4 週の HubSpot の応募の数。読めなければ None。
    pub(crate) records: Option<&'a HashMap<String, u64>>,
    pub(crate) today: NaiveDate,
    /// 取引 → 今の契約をその取引とする求人（索引の位置）。
    pub(crate) by_deal: &'a HashMap<String, Vec<usize>>,
    /// 求人（索引の位置）→ 同じ会社かを見る鍵。
    pub(crate) companies: &'a [String],
}
/// 索引から 1 回だけ作る、取引ごとの求人と会社の鍵。
pub(super) fn layout(base: &Base) -> (HashMap<String, Vec<usize>>, Vec<String>) {
    let mut by_deal: HashMap<String, Vec<usize>> = HashMap::new();
    let mut companies = Vec::with_capacity(base.index.records.len());
    for (i, row) in base.index.records.iter().enumerate() {
        match base.contract(row) {
            Some(c) => {
                by_deal.entry(c.deal.id.clone()).or_default().push(i);
                companies.push(
                    base.company_id(c.deal)
                        .map(|id| format!("会社{id}"))
                        .unwrap_or_else(|| format!("取引{}", c.deal.id)),
                );
            }
            None => companies.push(format!("求人{}", row.id)),
        }
    }
    (by_deal, companies)
}
impl Ctx<'_> {
    fn row(&self, i: usize) -> &Listing {
        &self.base.index.records[i]
    }
    fn facts(&self, i: usize) -> Option<&Facts> {
        self.facts.get(&self.row(i).id)
    }
    fn company_key(&self, i: usize) -> &str {
        &self.companies[i]
    }
    fn deal_rows(&self, deal: &Deal) -> &[usize] {
        self.by_deal.get(&deal.id).map_or(&[], Vec::as_slice)
    }
    /// この案件の、この媒体の求人（索引の位置）。
    pub(crate) fn own(&self, deal: &Deal, media: &str) -> Vec<usize> {
        self.deal_rows(deal)
            .iter()
            .copied()
            .filter(|i| self.row(*i).media == media)
            .collect()
    }
}

pub(super) fn evaluate<'a>(ctx: &Ctx<'a>, unit: &Unit<'a>) -> Verdict<'a> {
    let Some(cal) = ctx.calendars.get(unit.media) else {
        return Verdict::Skip(Skip::Hole, 0);
    };
    let own = ctx.own(unit.deal, unit.media);
    let healths: Vec<(usize, Health)> = own
        .iter()
        .map(|i| (*i, health(ctx.row(*i), ctx.facts(*i), cal)))
        .collect();
    let usable: Vec<usize> = healths
        .iter()
        .filter(|(_, h)| *h == Health::Usable)
        .map(|(i, _)| *i)
        .collect();
    let bad = |h: Health| healths.iter().filter(|(_, x)| *x == h).count();
    if usable.is_empty() {
        for (h, skip) in [
            (Health::NoData, Skip::NoData),
            (Health::WrongJob, Skip::WrongJob),
            (Health::Stale, Skip::Stale),
        ] {
            if bad(h) > 0 {
                return Verdict::Skip(skip, bad(h));
            }
        }
        return Verdict::Skip(Skip::NotListed, 0);
    }
    let recent_w = cal.recent();
    if cal.has_hole(recent_w) {
        return Verdict::Skip(Skip::Hole, 0);
    }
    let mut recent = Sum::default();
    let mut base = Sum::default();
    let mut fresh = 0u32;
    for i in &usable {
        let f = ctx.facts(*i).expect("usable");
        let s = window(f, recent_w);
        if f.weeks
            .keys()
            .next()
            .is_some_and(|d| *d >= recent_w.0 - Days::new(7))
        {
            fresh += s.weeks;
        }
        recent.add(&s);
        if !cal.has_hole(cal.base()) {
            base.add(&window(f, cal.base()));
        }
    }
    if recent.weeks < MIN_LISTING_WEEKS {
        return Verdict::Skip(Skip::Few, 0);
    }
    // 近い他社: 直近 4 週に 2 週以上数字のある会社の、応募の合計 ÷ 求人 × 週（1 社が大きく引っぱらないよう、
    // 応募が最多の 1 社を除く。質問の画面の「最多の 1 社を除いた値」と同じ考え）。
    let pooled = |w: (NaiveDate, NaiveDate)| -> (Option<f64>, usize) {
        let mut by: BTreeMap<String, Sum> = BTreeMap::new();
        for i in &unit.pool {
            let Some(f) = ctx.facts(*i) else { continue };
            if health(ctx.row(*i), Some(f), cal) != Health::Usable && w == recent_w {
                continue;
            }
            by.entry(ctx.company_key(*i).to_owned())
                .or_default()
                .add(&window(f, w));
        }
        let mut kept: Vec<Sum> = by.into_values().filter(|s| s.weeks >= 2).collect();
        let companies = kept.len();
        kept.sort_by_key(|s| s.apps);
        if kept.len() > 1 {
            kept.pop();
        }
        let mut total = Sum::default();
        for s in &kept {
            total.add(s);
        }
        (total.rate(), companies)
    };
    let (rate, pool_companies) = pooled(recent_w);
    let Some(pool_rate) = rate else {
        return Verdict::Skip(Skip::NoPool, 0);
    };
    if pool_companies < MIN_POOL_COMPANIES {
        return Verdict::Skip(Skip::NoPool, 0);
    }
    if pool_rate < MIN_POOL_RATE {
        return Verdict::Skip(Skip::PoolLow, 0);
    }
    let own_rate = recent.rate().unwrap_or(0.0);
    let shortfall = pool_rate * f64::from(recent.weeks) / 4.0 - recent.apps as f64;
    if own_rate > pool_rate * LOW_RATIO || shortfall < MIN_SHORTFALL {
        return Verdict::Fine;
    }
    // ここから先は「低い」案件。記録の穴で低く見えているだけのものを除く。
    if f64::from(fresh) >= f64::from(recent.weeks) * SWITCH_SHARE {
        return Verdict::Skip(Skip::Switched, 0);
    }
    let records = ctx.records.map(|m| {
        usable
            .iter()
            .map(|i| m.get(&ctx.row(*i).id).copied().unwrap_or(0))
            .sum::<u64>()
    });
    // HubSpot の応募の記録の方が多いときは、記録で数え直しても低いかを見る（媒体の数字の穴で低く見えているだけなら除く）。
    if let Some(r) = records.filter(|r| *r > recent.apps) {
        let rate = r as f64 / f64::from(recent.weeks) * 4.0;
        let short = pool_rate * f64::from(recent.weeks) / 4.0 - r as f64;
        if rate > pool_rate * LOW_RATIO || short < MIN_SHORTFALL {
            return Verdict::Skip(Skip::RecordGap, 0);
        }
    }
    let other_media = ctx.records.map(|m| {
        ctx.deal_rows(unit.deal)
            .iter()
            .filter(|i| ctx.row(**i).media != unit.media)
            .map(|i| m.get(&ctx.row(*i).id).copied().unwrap_or(0))
            .sum::<u64>()
    });
    if other_media.is_some_and(|n| n >= OTHER_MEDIA_APPS) {
        return Verdict::Skip(Skip::OtherMedia, 0);
    }
    let pool_base_rate = (!cal.has_hole(cal.base()))
        .then(|| pooled(cal.base()).0)
        .flatten();
    Verdict::Flag(Eval {
        deal: unit.deal,
        media: unit.media,
        kind: unit.kind.clone(),
        own: usable,
        pool: unit.pool.clone(),
        recent,
        base,
        pool_rate,
        pool_base_rate,
        pool_companies,
        shortfall: round2(shortfall),
        records,
    })
}

// ---------------------------------------------------------------- 手を打った直後

/// この案件のどれかの求人（媒体を問わない）を、直近 21 日に変えた・出したか。何をしたかの文。
pub(super) fn acted(ctx: &Ctx, deal: &Deal) -> Option<String> {
    let since = ctx.today - Days::new(ACTED_DAYS);
    let started = |row: &Listing| row.listing_started_on.as_deref().and_then(owner_todo::date);
    // それより前から出していた求人の名前（同じ名前で出し直したのか、新しい求人なのかを分ける）。
    let older: BTreeSet<&str> = ctx
        .deal_rows(deal)
        .iter()
        .map(|i| ctx.row(*i))
        .filter(|r| started(r).is_none_or(|d| d < since))
        .filter_map(|r| r.title.as_deref())
        .collect();
    let mut done: Vec<(NaiveDate, String)> = vec![];
    for &i in ctx.deal_rows(deal) {
        let row = ctx.row(i);
        if let Some(f) = ctx.facts(i) {
            for c in f.changes.iter().filter(|c| c.day >= since) {
                done.push((c.day, c.kind.did().to_owned()));
            }
        }
        if let Some(d) = started(row).filter(|d| *d >= since) {
            let again = row.title.as_deref().is_some_and(|t| older.contains(t));
            done.push((
                d,
                if again {
                    "同じ求人名で出し直した"
                } else {
                    "求人を出した"
                }
                .into(),
            ));
        }
    }
    done.sort();
    done.dedup();
    let last = done.last()?.0;
    let what: Vec<String> = done
        .iter()
        .rev()
        .take(3)
        .map(|(d, t)| format!("{} {t}", md(*d)))
        .collect();
    Some(format!("{}（最後は {}）", what.join("・"), md(last)))
}

// ---------------------------------------------------------------- 変えた後の効果（差の差）

/// 変えた 1 件と、同じ週の変えていない求人との比べ。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Event {
    pub(crate) listing: usize,
    pub(crate) company: String,
    pub(crate) change: Change,
    pub(crate) before: f64,
    pub(crate) after: f64,
    pub(crate) control_before: f64,
    pub(crate) control_after: f64,
    pub(crate) controls: usize,
}
impl Event {
    pub(crate) fn lift(&self) -> f64 {
        (self.after - self.before) - (self.control_after - self.control_before)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Effect {
    pub(crate) kind: ChangeKind,
    pub(crate) events: Vec<Event>,
    pub(crate) companies: usize,
    pub(crate) lift: f64,
    pub(crate) positive_share: f64,
    pub(crate) controls: usize,
}
impl Effect {
    pub(crate) fn strong(&self) -> bool {
        self.events.len() >= MIN_EVENTS
            && self.companies >= MIN_EVENT_COMPANIES
            && self.lift >= MIN_LIFT
            && self.positive_share >= MIN_POSITIVE_SHARE
            && self.mean(|e| e.after - e.before) >= MIN_GAIN
    }
    fn mean(&self, f: impl Fn(&Event) -> f64) -> f64 {
        self.events.iter().map(f).sum::<f64>() / self.events.len().max(1) as f64
    }
}
/// 窓の中の、数字のある週の数と 1 求人 4 週あたりの応募。
fn rate_in(f: &Facts, w: (NaiveDate, NaiveDate)) -> Option<f64> {
    let s = window(f, w);
    (s.weeks as usize >= MIN_WINDOW_WEEKS).then(|| s.apps as f64 / f64::from(s.weeks) * 4.0)
}
/// 同じ職種の求人（`pool`、履歴を読んだもの）で、種類ごとに「変えた後」を比べる。
pub(super) fn effects(ctx: &Ctx, pool: &[usize], latest: NaiveDate) -> Vec<Effect> {
    let with_history: Vec<(usize, &Facts)> = pool
        .iter()
        .filter_map(|i| Some((*i, ctx.facts(*i).filter(|f| f.history_from.is_some())?)))
        .collect();
    let mut out = vec![];
    for kind in ChangeKind::ALL {
        let mut events = vec![];
        for (i, f) in &with_history {
            // 求人ごとに最初の 1 回だけ。
            let Some(change) = f.changes.iter().find(|c| {
                c.kind == kind
                    && f.history_from.is_some_and(|h| c.day > h)
                    && week_of(c.day) + Days::new(28) <= latest
            }) else {
                continue;
            };
            let at = week_of(change.day);
            let before_w = (at - Days::new(28), at - Days::new(7));
            let after_w = (at + Days::new(7), at + Days::new(28));
            let (Some(before), Some(after)) = (rate_in(f, before_w), rate_in(f, after_w)) else {
                continue;
            };
            let company = ctx.company_key(*i).to_owned();
            // 比べる相手: 履歴が変えた週までにあり、前後の窓の中に記録された変更が無い求人。
            // 履歴より前（HRハッカーは 2026-10-09 より前）の変更は分からない。
            let quiet = |g: &Facts| {
                g.history_from.is_some_and(|h| h <= at)
                    && !g
                        .changes
                        .iter()
                        .any(|c| c.day >= before_w.0 && c.day <= after_w.1 + Days::new(6))
            };
            let controls: Vec<(f64, f64)> = with_history
                .iter()
                .filter(|(j, g)| ctx.company_key(*j) != company && quiet(g))
                .filter_map(|(_, g)| Some((rate_in(g, before_w)?, rate_in(g, after_w)?)))
                .collect();
            if controls.len() < MIN_CONTROLS {
                continue;
            }
            let n = controls.len() as f64;
            events.push(Event {
                listing: *i,
                company,
                change: change.clone(),
                before,
                after,
                control_before: controls.iter().map(|c| c.0).sum::<f64>() / n,
                control_after: controls.iter().map(|c| c.1).sum::<f64>() / n,
                controls: controls.len(),
            });
        }
        if events.is_empty() {
            continue;
        }
        let companies = events
            .iter()
            .map(|e| &e.company)
            .collect::<BTreeSet<_>>()
            .len();
        let lift = events.iter().map(Event::lift).sum::<f64>() / events.len() as f64;
        let positive_share =
            events.iter().filter(|e| e.lift() > 0.0).count() as f64 / events.len() as f64;
        let controls = events.iter().map(|e| e.controls).max().unwrap_or(0);
        out.push(Effect {
            kind,
            events,
            companies,
            lift: round2(lift),
            positive_share,
            controls,
        });
    }
    out
}

// ---------------------------------------------------------------- 提案

pub(super) struct Proposal {
    pub(crate) action: Option<String>,
    pub(crate) unknown: Option<String>,
    pub(crate) ground_kind: GroundKind,
    pub(crate) grounds: Vec<String>,
    pub(crate) examples: Vec<ProactiveExample>,
}
fn pay_median(ctx: &Ctx, rows: &[usize], kind: &str) -> Option<f64> {
    let mut v: Vec<f64> = rows
        .iter()
        .filter_map(|i| similar::pay_of(ctx.row(*i)))
        .filter(|(k, _)| *k == kind)
        .map(|(_, n)| n)
        .collect();
    median(&mut v)
}
fn own_pay(ctx: &Ctx, e: &Eval) -> Option<(&'static str, f64)> {
    let pays: Vec<(&'static str, f64)> = e
        .own
        .iter()
        .filter_map(|i| similar::pay_of(ctx.row(*i)))
        .collect();
    let kind = pays.first()?.0;
    let mut same: Vec<f64> = pays
        .iter()
        .filter(|(k, _)| *k == kind)
        .map(|(_, n)| *n)
        .collect();
    median(&mut same).map(|m| (kind, m))
}
fn pay_text((kind, n): (&str, f64)) -> String {
    similar::pay_text((kind, n))
}

/// 表示 → クリック → 応募のどこで近い他社より大きく低いか（直近 8 週）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    /// 表示が近い他社の半分以下。
    Show,
    /// 表示のうちクリックされる割合が低い。
    Click,
    /// クリックのうち応募になる割合が低い。
    Apply,
}
impl Stage {
    /// その段に効く本文の変更。
    fn kinds(self) -> &'static [ChangeKind] {
        match self {
            Stage::Show => &[ChangeKind::Title],
            Stage::Click => &[ChangeKind::Title, ChangeKind::Catch],
            Stage::Apply => &[
                ChangeKind::PayUp,
                ChangeKind::Qualification,
                ChangeKind::Work,
                ChangeKind::HolidaysUp,
            ],
        }
    }
}
/// 直近 8 週の、この案件と近い他社の数字。
pub(super) struct Funnel {
    label: String,
    own: Sum,
    pool: Sum,
}
impl Funnel {
    fn of(ctx: &Ctx, e: &Eval) -> Option<Self> {
        let cal = ctx.calendars.get(e.media)?;
        let w = (cal.latest - Days::new(7 * 7), cal.latest);
        let sum = |rows: &[usize]| {
            let mut s = Sum::default();
            for i in rows {
                if let Some(f) = ctx.facts(*i) {
                    s.add(&window(f, w));
                }
            }
            s
        };
        Some(Self {
            label: range_label(w),
            own: sum(&e.own),
            pool: sum(&e.pool),
        })
    }
    fn enough(&self) -> bool {
        self.pool.impressions >= MIN_POOL_IMPRESSIONS && self.own.weeks > 0
    }
    fn per(s: &Sum, v: u64) -> f64 {
        v as f64 / f64::from(s.weeks.max(1))
    }
    fn impressions(&self) -> (f64, f64) {
        (
            Self::per(&self.own, self.own.impressions),
            Self::per(&self.pool, self.pool.impressions),
        )
    }
    fn cost(&self) -> (f64, f64) {
        (
            Self::per(&self.own, self.own.cost),
            Self::per(&self.pool, self.pool.cost),
        )
    }
    fn ctr(&self) -> Option<(f64, f64)> {
        Some((
            pct(self.own.clicks, self.own.impressions)?,
            pct(self.pool.clicks, self.pool.impressions)?,
        ))
    }
    fn apply(&self) -> Option<(f64, f64)> {
        Some((
            pct(self.own.apps, self.own.clicks)?,
            pct(self.pool.apps, self.pool.clicks)?,
        ))
    }
    /// 一番上流の、大きく低い段。数字が足りなければ None。
    fn weak(&self) -> Option<Stage> {
        if !self.enough() {
            return None;
        }
        let (imp, pool_imp) = self.impressions();
        if imp <= pool_imp * FUNNEL_LOW {
            return Some(Stage::Show);
        }
        if let (true, Some((o, p))) = (self.own.impressions >= MIN_IMPRESSIONS, self.ctr()) {
            if o <= p * CTR_LOW {
                return Some(Stage::Click);
            }
        }
        if let (true, Some((o, p))) = (self.own.clicks >= MIN_CLICKS, self.apply()) {
            if o <= p * FUNNEL_LOW {
                return Some(Stage::Apply);
            }
        }
        None
    }
}

pub(super) fn propose(ctx: &Ctx, e: &Eval, effects: &[Effect]) -> Proposal {
    let own_pay = own_pay(ctx, e);
    let pool_pay = own_pay.and_then(|(k, _)| pay_median(ctx, &e.pool, k));
    let pay_low = match (own_pay, pool_pay) {
        (Some((_, own)), Some(pool)) => own <= pool * PAY_BELOW,
        _ => false,
    };
    let funnel = Funnel::of(ctx, e);
    let weak = funnel.as_ref().and_then(Funnel::weak);
    let numbers = |action: String, grounds: Vec<String>| Proposal {
        action: Some(action),
        unknown: None,
        ground_kind: GroundKind::Numbers,
        grounds,
        examples: vec![],
    };
    // 1. 表示が少なく、費用も近い他社より少ない: まず予算。
    if let (Some(Stage::Show), Some(f)) = (weak, &funnel) {
        let (imp, cost) = (f.impressions(), f.cost());
        if f.pool.cost > 0 && cost.0 <= cost.1 * 0.6 {
            return numbers(
                "掲載の予算（クリック単価）を、近い他社並みに見直す".into(),
                vec![
                    format!(
                        "直近 8 週（{}）の 1 求人 1 週あたりの表示は {} 回。近い他社は {} 回。",
                        f.label,
                        comma(imp.0.round() as u64),
                        comma(imp.1.round() as u64)
                    ),
                    format!(
                        "1 求人 1 週あたりの費用は {} 円。近い他社は {} 円。",
                        comma(cost.0.round() as u64),
                        comma(cost.1.round() as u64)
                    ),
                ],
            );
        }
    }
    // 2. 近い他社が変えた後に増えたもの。弱い段が分かれば、その段に効く変更だけ。
    //    この案件が直近 8 週に同じ変更をしていないもの。給与は近い他社より低いときだけ。
    let recent_change = |k: ChangeKind| {
        e.own.iter().any(|i| {
            ctx.facts(*i).is_some_and(|f| {
                f.changes
                    .iter()
                    .any(|c| c.kind == k && c.day + Days::new(56) >= ctx.today)
            })
        })
    };
    let best = effects
        .iter()
        .filter(|x| x.strong() && !recent_change(x.kind))
        .filter(|x| weak.is_none_or(|s| s.kinds().contains(&x.kind)))
        .filter(|x| x.kind != ChangeKind::PayUp || pay_low)
        .max_by(|a, b| a.lift.total_cmp(&b.lift));
    if let Some(x) = best {
        let mut grounds = vec![format!(
            "同じ職種（{}）の他社の求人で、{}{} 件（{} 社）は、変えた後の 4 週の応募が 1 求人あたり {} 件 → {} 件。同じ週に何も変えていない同じ職種の他社の求人は {} 件 → {} 件で、差し引き {} 件多く増えた（{} 件中 {} 件で増えた）。",
            e.kind,
            x.kind.did(),
            x.events.len(),
            x.companies,
            n2(x.mean(|v| v.before)),
            n2(x.mean(|v| v.after)),
            n2(x.mean(|v| v.control_before)),
            n2(x.mean(|v| v.control_after)),
            n2(x.lift),
            x.events.len(),
            x.events.iter().filter(|v| v.lift() > 0.0).count(),
        )];
        if let (Some(stage), Some(f)) = (weak, &funnel) {
            grounds.push(stage_line(stage, f));
        }
        if x.kind == ChangeKind::PayUp {
            if let (Some(own), Some(pool)) = (own_pay, pool_pay) {
                grounds.push(format!(
                    "この案件の給与の下限は{}。近い他社の求人の真ん中は{}。",
                    pay_text(own),
                    pay_text((own.0, pool))
                ));
            }
        }
        grounds.push("変えた求人を選んだのは各社の判断で、無作為ではありません。ほかの理由で増えた可能性は残ります。".into());
        let mut events: Vec<&Event> = x.events.iter().collect();
        events.sort_by(|a, b| b.lift().total_cmp(&a.lift()));
        let examples = events
            .iter()
            .take(3)
            .map(|v| {
                let row = ctx.row(v.listing);
                ProactiveExample {
                    company: ctx
                        .base
                        .contract(row)
                        .map(|c| ctx.base.company(c.deal))
                        .unwrap_or_default(),
                    url: listing_url(&row.id),
                    did: if v.change.before.is_empty() {
                        x.kind.did().into()
                    } else {
                        format!(
                            "{}（{} → {}）",
                            x.kind.did(),
                            v.change.before,
                            v.change.after
                        )
                    },
                    day: md(v.change.day),
                    before: round2(v.before),
                    after: round2(v.after),
                }
            })
            .collect();
        return Proposal {
            action: Some(x.kind.todo().into()),
            unknown: None,
            ground_kind: GroundKind::ChangeEffect,
            grounds,
            examples,
        };
    }
    // 3. 近い他社との数字の比べ（直近 8 週）。
    let Some(f) = funnel.filter(Funnel::enough) else {
        return unknown(
            "直近 8 週の近い他社の数字が少なく、表示・クリック・応募のどこで差がついているかを比べられないため。"
                .into(),
        );
    };
    match weak {
        Some(Stage::Show) => unknown(format!(
            "{}。ただし費用は近い他社並みで、何を変えるとよいかの根拠が無いため。",
            stage_line(Stage::Show, &f).trim_end_matches('。')
        )),
        Some(Stage::Click) => numbers(
            "求人名とキャッチコピーを見直す（表示のうちクリックされる割合が低い）".into(),
            vec![stage_line(Stage::Click, &f)],
        ),
        Some(Stage::Apply) => match (pay_low, own_pay, pool_pay) {
            (true, Some(own_pay), Some(pool_pay)) => numbers(
                format!(
                    "給与の下限を見直す（いま{}、近い他社の真ん中は{}）",
                    pay_text(own_pay),
                    pay_text((own_pay.0, pool_pay))
                ),
                vec![
                    stage_line(Stage::Apply, &f),
                    format!(
                        "給与の下限は{}。近い他社の求人の真ん中は{}。",
                        pay_text(own_pay),
                        pay_text((own_pay.0, pool_pay))
                    ),
                ],
            ),
            _ => unknown(format!(
                "{}。ただし給与は近い他社並みかそれ以上で、何を変えるとよいかの根拠が無いため。",
                stage_line(Stage::Apply, &f).trim_end_matches('。')
            )),
        },
        None => unknown(format!(
            "直近 8 週（{}）の表示・クリック・応募の割合に、近い他社と比べて大きな差が無い（または数字が少ない）ため。",
            f.label
        )),
    }
}
/// 弱い段の数字の文。
fn stage_line(stage: Stage, f: &Funnel) -> String {
    match stage {
        Stage::Show => {
            let (o, p) = f.impressions();
            format!(
                "直近 8 週（{}）の 1 求人 1 週あたりの表示は {} 回。近い他社は {} 回。",
                f.label,
                comma(o.round() as u64),
                comma(p.round() as u64)
            )
        }
        Stage::Click => {
            let (o, p) = f.ctr().unwrap_or_default();
            format!(
                "直近 8 週（{}）の表示のうちクリックされた割合は {:.1}%（表示 {} 回）。近い他社は {:.1}%（表示 {} 回）。",
                f.label,
                o,
                comma(f.own.impressions),
                p,
                comma(f.pool.impressions)
            )
        }
        Stage::Apply => {
            let (o, p) = f.apply().unwrap_or_default();
            format!(
                "直近 8 週（{}）のクリックのうち応募になった割合は {:.1}%（クリック {} 回）。近い他社は {:.1}%（クリック {} 回）。",
                f.label,
                o,
                comma(f.own.clicks),
                p,
                comma(f.pool.clicks)
            )
        }
    }
}
fn unknown(reason: String) -> Proposal {
    Proposal {
        action: None,
        unknown: Some(format!("理由は分からない。{reason}")),
        ground_kind: GroundKind::None,
        grounds: vec![],
        examples: vec![],
    }
}

// ---------------------------------------------------------------- なぜ・いつから

pub(super) fn why(ctx: &Ctx, e: &Eval) -> (Vec<String>, String) {
    let cal = &ctx.calendars[e.media];
    let recent_w = cal.recent();
    let own_rate = e.recent.rate().unwrap_or(0.0);
    let mut lines = vec![format!(
        "直近 4 週（{}）の応募は {} 件（求人 {} 件・表示のあった週は延べ {} 週）。1 求人 4 週あたり {} 件。",
        range_label(recent_w),
        e.recent.apps,
        e.own.len(),
        e.recent.weeks,
        n2(own_rate)
    )];
    lines.push(format!(
        "同じ 4 週の近い他社（{} 社。応募が最多の 1 社を除く）は 1 求人 4 週あたり {} 件。近い他社並みなら約 {} 件来ていた計算で、{} 件足りない。",
        e.pool_companies,
        n2(e.pool_rate),
        n2(e.pool_rate * f64::from(e.recent.weeks) / 4.0),
        n2(e.shortfall)
    ));
    // 最後に応募があった週。
    let last_app = e
        .own
        .iter()
        .filter_map(|i| ctx.facts(*i))
        .flat_map(|f| f.weeks.iter().filter(|(_, w)| w.apps > 0).map(|(d, _)| *d))
        .max();
    let since;
    let base_rate = e.base.rate();
    match (e.recent.apps, last_app) {
        (0, Some(d)) => {
            let weeks = (cal.latest - d).num_days() / 7;
            lines.push(format!(
                "最後に応募があったのは {} の週。そこから {} 週、応募が無い。",
                md(d),
                weeks
            ));
            since = format!("{} の週を最後に応募なし", md(d));
        }
        (0, None) => {
            let first = e
                .own
                .iter()
                .filter_map(|i| ctx.facts(*i))
                .filter_map(|f| f.weeks.keys().next().copied())
                .min();
            if let Some(f) = first {
                lines.push(format!(
                    "数字のある {} の週から、応募は 1 件も無い。",
                    md(f)
                ));
            }
            since = first.map_or_else(
                || "応募が無い".into(),
                |f| format!("{} の週から応募なし", md(f)),
            );
        }
        _ => {
            since = match (base_rate, e.pool_base_rate) {
                (Some(b), Some(p)) if b >= p * LOW_RATIO => {
                    format!("{} の週から下がった", md(recent_w.0))
                }
                (Some(_), Some(_)) => format!("{} より前から少ない", md(cal.base().0)),
                _ => format!("直近 4 週（{} から）", md(recent_w.0)),
            };
        }
    }
    if let (Some(b), Some(p)) = (base_rate, e.pool_base_rate) {
        lines.push(format!(
            "その前の 8 週（{}）は 1 求人 4 週あたり {} 件、近い他社は {} 件。",
            range_label(cal.base()),
            n2(b),
            n2(p)
        ));
    }
    (lines, since)
}

// ---------------------------------------------------------------- まとめる

pub(super) struct Inputs<'a> {
    pub(crate) ctx: Ctx<'a>,
    pub(crate) units: Vec<Unit<'a>>,
    /// 比べられなかった案件の数。
    pub(crate) not_comparable: usize,
    /// HRハッカー・AirWork の求人が 1 件も無い案件の数。
    pub(crate) no_listings: usize,
    pub(crate) owners: &'a [owner_todo::Owner],
    /// 職種 → 効果（HRハッカーだけ）。
    pub(crate) effects: &'a HashMap<String, Vec<Effect>>,
    /// 掲載中で週の数字があるのに、どの契約にも結び付いていない求人の数。
    pub(crate) unlinked: usize,
    /// 案件 → 直近 14 日の MTG・送ったメールの最後の日。読めなければ空。
    pub(crate) touches: &'a HashMap<String, read::Touch>,
}

pub(super) fn assemble(input: &Inputs) -> (ProactiveResponse, Vec<Value>, Vec<Value>) {
    let ctx = &input.ctx;
    let mut skips: BTreeMap<Skip, (usize, usize)> = BTreeMap::new();
    let mut flagged: Vec<Eval> = vec![];
    let mut skipped: Vec<Value> = vec![];
    for unit in &input.units {
        match evaluate(ctx, unit) {
            Verdict::Flag(e) => flagged.push(e),
            Verdict::Fine => {}
            Verdict::Skip(s, n) => {
                let entry = skips.entry(s).or_default();
                entry.0 += 1;
                entry.1 += n;
                // 確かめ用の明細（画面には出さない）。
                let own: Vec<Value> = ctx
                    .own(unit.deal, unit.media)
                    .iter()
                    .map(|i| {
                        let f = ctx.facts(*i);
                        json!({
                            "id": ctx.row(*i).id,
                            "status": ctx.row(*i).publication_status,
                            "first": f.and_then(|f| f.weeks.keys().next().copied()),
                            "last": f.and_then(|f| f.weeks.keys().next_back().copied()),
                            "weeks": f.map(|f| f.weeks.len()),
                            "wrong_job": f.map(|f| f.wrong_job),
                        })
                    })
                    .collect();
                skipped.push(json!({
                    "deal_id": unit.deal.id, "reason": format!("{s:?}"), "media": unit.media,
                    "kind": unit.kind, "pool": unit.pool.len(), "own": own,
                }));
            }
        }
    }
    if input.not_comparable > 0 {
        skips.entry(Skip::NotComparable).or_default().0 += input.not_comparable;
    }
    if input.no_listings > 0 {
        skips.entry(Skip::NotListed).or_default().0 += input.no_listings;
    }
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
    let mut groups: BTreeMap<String, ProactiveOwner> = BTreeMap::new();
    let mut detail: Vec<Value> = vec![];
    let mut waiting = 0;
    let flagged_n = flagged.len();
    flagged.sort_by(|a, b| {
        b.shortfall
            .total_cmp(&a.shortfall)
            .then_with(|| a.deal.id.cmp(&b.deal.id))
    });
    for e in &flagged {
        let name = owner_name(e.deal);
        let group = groups
            .entry(name.clone())
            .or_insert_with(|| ProactiveOwner {
                name,
                cards: vec![],
                waiting: vec![],
            });
        let done = acted(ctx, e.deal);
        let empty = vec![];
        let fx = if e.media == "hrh" {
            input.effects.get(&e.kind).unwrap_or(&empty)
        } else {
            &empty
        };
        let p = propose(ctx, e, fx);
        let (why, since) = why(ctx, e);
        let mut notes = vec![];
        if e.media != "hrh" {
            notes.push("AirWork の求人は、本文の変更の記録が 11 月下旬からしか無いため、「近い他社が変えた後」の比べは使っていません。".into());
        }
        let recent_touch = input.touches.get(&e.deal.id).and_then(|t| {
            let mut parts = vec![];
            if let Some(d) = t.meeting {
                parts.push(format!("MTG {}", md(d)));
            }
            if let Some(d) = t.email {
                parts.push(format!("送ったメール {}", md(d)));
            }
            (!parts.is_empty()).then(|| {
                format!(
                    "直近 {TOUCH_DAYS} 日の HubSpot の記録: {}",
                    parts.join("・")
                )
            })
        });
        if let Some(r) = e.records {
            notes.push(format!(
                "HubSpot の応募の記録（直近 4 週、この求人の分）は {r} 件。媒体の週の数字とほぼ同じため、記録の穴ではないとみています。"
            ));
        }
        let card = ProactiveCard {
            deal_id: e.deal.id.clone(),
            deal_name: e.deal.name.clone().unwrap_or_default(),
            deal_url: deal_url(&e.deal.id),
            company: ctx.base.company(e.deal),
            occupation: e.kind.clone(),
            media: applied::media_label(e.media).into(),
            why,
            since,
            shortfall: e.shortfall,
            action: p.action,
            unknown: p.unknown,
            ground_kind: p.ground_kind,
            grounds: p.grounds,
            examples: p.examples,
            listings: e
                .own
                .iter()
                .map(|i| {
                    let row = ctx.row(*i);
                    ProactiveLink {
                        label: occupation::label(row).unwrap_or("（職種なし）").to_owned(),
                        url: listing_url(&row.id),
                    }
                })
                .collect(),
            next_action: next_action(e.deal),
            recent_touch,
            notes,
        };
        let shown = done.is_none() && group.cards.len() < PER_OWNER;
        detail.push(json!({
            "owner": group.name,
            "shown": shown,
            "acted": done,
            "recent": {"weeks": e.recent.weeks, "apps": e.recent.apps, "impressions": e.recent.impressions, "clicks": e.recent.clicks},
            "base": {"weeks": e.base.weeks, "apps": e.base.apps},
            "pool_rate": e.pool_rate,
            "pool_base_rate": e.pool_base_rate,
            "pool_companies": e.pool_companies,
            "pool_listings": e.pool.len(),
            "records": e.records,
            "listing_ids": e.own.iter().map(|i| ctx.row(*i).id.clone()).collect::<Vec<_>>(),
            "card": serde_json::to_value(&card).unwrap_or_default(),
        }));
        if let Some(what) = done {
            waiting += 1;
            group.waiting.push(ProactiveWaiting {
                deal_name: e.deal.name.clone().unwrap_or_default(),
                deal_url: deal_url(&e.deal.id),
                company: ctx.base.company(e.deal),
                what,
            });
        } else if shown {
            group.cards.push(card);
        }
    }
    let shown = groups.values().map(|g| g.cards.len()).sum();
    let mut excluded: Vec<ProactiveExcluded> = skips
        .iter()
        .filter(|(s, _)| s.is_hole())
        .map(|(s, (d, l))| {
            let (reason, note) = s.label();
            ProactiveExcluded {
                reason: reason.into(),
                deals: *d,
                listings: *l,
                note: note.into(),
            }
        })
        .collect();
    if input.unlinked > 0 {
        excluded.push(ProactiveExcluded {
            reason: "契約に結び付いていない求人".into(),
            deals: 0,
            listings: input.unlinked,
            note: "掲載中で週の数字もあるが、どの取引にも結び付いていない求人。どの案件の数字にも入れていない。".into(),
        });
    }
    excluded.extend(
        skips
            .iter()
            .filter(|(s, _)| !s.is_hole())
            .map(|(s, (d, l))| {
                let (reason, note) = s.label();
                ProactiveExcluded {
                    reason: format!("（判断しない）{reason}"),
                    deals: *d,
                    listings: *l,
                    note: note.into(),
                }
            }),
    );
    let hrh = ctx.calendars.get("hrh");
    let mut notes = vec![
        "「応募」は媒体の週の数字（HRハッカーは Indeed に出した分、AirWork は AirWork の数字）です。HubSpot の応募の記録とは数え方が違います。".into(),
        "「近い他社」は、質問の画面の「近い顧客の実績」と同じ決まりで選んだ他社の求人です（職種・都道府県・雇用形態・業種・会社の人数・給与から、足りるまで条件を外す）。".into(),
        "担当は名前の順です。人の成績の順位ではありません。".into(),
    ];
    if let Some(c) = hrh {
        if !c.holes.is_empty() {
            notes.push(format!(
                "HRハッカーの数字の無い週: {}",
                c.holes
                    .iter()
                    .map(|d| md(*d))
                    .collect::<Vec<_>>()
                    .join("・")
            ));
        }
    }
    if ctx.records.is_none() {
        notes.push("HubSpot の応募の記録を読めなかったため、「応募の記録の方が多い」の確かめはしていません。".into());
    }
    let mut owners: Vec<ProactiveOwner> = groups.into_values().collect();
    owners.sort_by(|a, b| {
        let none = |g: &ProactiveOwner| g.name.starts_with('（');
        none(a).cmp(&none(b)).then_with(|| a.name.cmp(&b.name))
    });
    let response = ProactiveResponse {
        status: ProactiveStatus::Ready,
        message: None,
        computed_at: chrono::Utc::now().to_rfc3339(),
        listings_at: ctx.base.index.built_at.clone(),
        recent: hrh.map(|c| range_label(c.recent())).unwrap_or_default(),
        base: hrh.map(|c| range_label(c.base())).unwrap_or_default(),
        checked: input.units.len() + input.not_comparable + input.no_listings,
        flagged: flagged_n,
        shown,
        waiting,
        excluded,
        owners,
        notes,
    };
    (response, detail, skipped)
}
fn next_action(deal: &Deal) -> Option<String> {
    let day = deal.assignment.actionyotei.as_deref()?;
    let day = owner_todo::date(day).map_or_else(|| day.to_owned(), md);
    Some(match deal.assignment.actionnaiyou.as_deref() {
        Some(what) => format!("{day} {what}"),
        None => format!("{day}（内容は未入力）"),
    })
}

// ---------------------------------------------------------------- HubSpot から集めて組み立てる

/// 比べる対象の案件: 契約中の納品管理で、HRハッカーか AirWork の求人がある。
fn candidates(base: &Base) -> Vec<&Deal> {
    base.index
        .deals
        .iter()
        .filter(|d| Base::active(d) && is_delivery(d.pipeline.as_deref()))
        .collect()
}

/// 一通り計算する（HubSpot を読む）。
pub(super) async fn build(service: &JobReadService) -> Result<ProactiveResponse, ToolError> {
    build_inner(service).await.map(|(r, _)| r)
}
/// 画面と同じ結果に、確かめ用の明細（選んだ案件すべて・職種ごとの「変えた後」の表）を添える。運用者が手元で使う。
pub(crate) async fn build_with_detail(service: &JobReadService) -> Result<Value, ToolError> {
    let (response, detail) = build_inner(service).await?;
    Ok(json!({"response": response, "detail": detail}))
}
async fn build_inner(service: &JobReadService) -> Result<(ProactiveResponse, Value), ToolError> {
    // メモリ計測: 求人の週の数字と本文の履歴を読んで、先回りの提案を作る 1 回。
    let _task = crate::mem_watch::task("job_copy.proactive_build");
    let started = Instant::now();
    let base = Arc::new(Base::load(service).await?);
    let owners = owner_todo::owners(service).await?;
    let today = today();
    // 職種は全件 1 回だけ決める（案件ごとに数え直さない）。
    let worked = {
        let base = base.clone();
        tokio::task::spawn_blocking(move || {
            let kinds: Vec<Option<String>> =
                base.index.records.iter().map(occupation::of).collect();
            let (by_deal, companies) = layout(&base);
            let deals: Vec<String> = candidates(&base).iter().map(|d| d.id.clone()).collect();
            let mut units = vec![];
            let mut not_comparable = 0;
            let mut no_listings = 0;
            for id in deals {
                let deal = base.deal(&id).expect("candidate");
                let listed = by_deal.get(&id).is_some_and(|rows| {
                    rows.iter()
                        .any(|i| ["hrh", "airwork"].contains(&base.index.records[*i].media))
                });
                if !listed {
                    no_listings += 1;
                    continue;
                }
                match similar::pool(&base, deal, &kinds) {
                    Some((media, kind, pool)) => units.push((id, media, kind, pool)),
                    None => not_comparable += 1,
                }
            }
            (
                kinds,
                units,
                not_comparable,
                no_listings,
                by_deal,
                companies,
            )
        })
        .await
        .map_err(|_| fail("proactive_worker_failed"))?
    };
    let (kinds, raw_units, not_comparable, no_listings, by_deal, companies) = worked;
    // 1 回目: 案件の求人と近い他社の求人の、週の数字だけ。
    let mut ids: BTreeSet<String> = BTreeSet::new();
    for (id, _, _, pool) in &raw_units {
        for i in by_deal.get(id).into_iter().flatten().chain(pool) {
            ids.insert(base.index.records[*i].id.clone());
        }
    }
    let facts1 = read::read(service, &ids, &BTreeSet::new()).await?;
    let calendars = calendars(&base, &facts1);
    let records = match calendars.get("hrh").or_else(|| calendars.values().next()) {
        Some(cal) => {
            let (from, to) = cal.recent();
            applied::counts_by_listing(service, from, to + Days::new(6))
                .await
                .ok()
        }
        None => None,
    };
    // 2 回目: 選んだ案件の求人（媒体を問わない）と、同じ職種の HRハッカーの求人の本文の履歴。
    let flagged_ids: Vec<(String, String)> = {
        let ctx = Ctx {
            base: &base,
            facts: &facts1,
            calendars: &calendars,
            records: records.as_ref(),
            today,
            by_deal: &by_deal,
            companies: &companies,
        };
        raw_units
            .iter()
            .filter_map(|(id, media, kind, pool)| {
                let unit = Unit {
                    deal: base.deal(id)?,
                    media,
                    kind: kind.clone(),
                    pool: pool.clone(),
                };
                matches!(evaluate(&ctx, &unit), Verdict::Flag(_))
                    .then(|| (id.clone(), kind.clone()))
            })
            .collect()
    };
    let hrh_from = calendars
        .get("hrh")
        .map(|c| c.latest - Days::new(7 * 12))
        .unwrap_or(today);
    let wanted_kinds: BTreeSet<&str> = flagged_ids.iter().map(|(_, k)| k.as_str()).collect();
    let mut history: BTreeSet<String> = BTreeSet::new();
    let flagged_set: BTreeSet<&str> = flagged_ids.iter().map(|(d, _)| d.as_str()).collect();
    let mine_rows: BTreeSet<usize> = flagged_set
        .iter()
        .flat_map(|d| by_deal.get(*d).into_iter().flatten().copied())
        .collect();
    for (i, r) in base.index.records.iter().enumerate() {
        let mine = mine_rows.contains(&i);
        let peer = r.media == "hrh"
            && kinds[i]
                .as_deref()
                .is_some_and(|k| wanted_kinds.contains(k))
            && r.perf.as_ref().is_some_and(|p| p.latest_end >= hrh_from);
        if mine || peer {
            history.insert(r.id.clone());
        }
    }
    let facts2 = read::read(service, &history, &history).await?;
    let mut facts = facts1;
    facts.extend(facts2);
    let deal_list: Vec<String> = flagged_ids.iter().map(|(d, _)| d.clone()).collect();
    let touches = read::touches(service, &deal_list, today - Days::new(TOUCH_DAYS))
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = ?e, "proactive touches unavailable");
            HashMap::new()
        });
    let unlinked = base
        .index
        .records
        .iter()
        .filter(|r| r.publication_status.as_deref() == Some("掲載中"))
        .filter(|r| base.contract(r).is_none())
        .filter(|r| facts.get(&r.id).is_some_and(|f| !f.weeks.is_empty()))
        .count();
    let base2 = base.clone();
    let result = tokio::task::spawn_blocking(move || {
        let ctx = Ctx {
            base: &base2,
            facts: &facts,
            calendars: &calendars,
            records: records.as_ref(),
            today,
            by_deal: &by_deal,
            companies: &companies,
        };
        // 職種ごとの効果（同じ職種の HRハッカーの求人で、履歴を読んだもの）。
        let mut by_kind: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, r) in base2.index.records.iter().enumerate() {
            if r.media == "hrh" && facts.get(&r.id).is_some_and(|f| f.history_from.is_some()) {
                if let Some(k) = &kinds[i] {
                    by_kind.entry(k.clone()).or_default().push(i);
                }
            }
        }
        let latest = calendars.get("hrh").map(|c| c.latest);
        let effects: HashMap<String, Vec<Effect>> = match latest {
            Some(l) => by_kind
                .iter()
                .map(|(k, pool)| (k.clone(), effects(&ctx, pool, l)))
                .collect(),
            None => HashMap::new(),
        };
        let units: Vec<Unit> = raw_units
            .iter()
            .filter_map(|(id, media, kind, pool)| {
                Some(Unit {
                    deal: base2.deal(id)?,
                    media,
                    kind: kind.clone(),
                    pool: pool.clone(),
                })
            })
            .collect();
        let (response, flagged, skipped) = assemble(&Inputs {
            ctx,
            units,
            not_comparable,
            no_listings,
            owners: &owners,
            effects: &effects,
            unlinked,
            touches: &touches,
        });
        let table: Vec<Value> = effects
            .iter()
            .flat_map(|(k, list)| {
                list.iter().map(move |x| {
                    json!({
                        "occupation": k, "change": x.kind.did(), "events": x.events.len(),
                        "companies": x.companies, "lift": x.lift, "positive_share": round2(x.positive_share),
                        "strong": x.strong(),
                        "before": round2(x.mean(|v| v.before)), "after": round2(x.mean(|v| v.after)),
                        "control_before": round2(x.mean(|v| v.control_before)), "control_after": round2(x.mean(|v| v.control_after)),
                    })
                })
            })
            .collect();
        let calendars: Value = calendars
            .iter()
            .map(|(m, c)| (m.to_string(), json!({"latest": c.latest, "holes": c.holes})))
            .collect::<serde_json::Map<_, _>>()
            .into();
        (
            response,
            json!({"flagged": flagged, "skipped": skipped, "effects": table, "calendars": calendars}),
        )
    })
    .await
    .map_err(|_| fail("proactive_worker_failed"))?;
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        checked = result.0.checked,
        flagged = result.0.flagged,
        shown = result.0.shown,
        "proactive hints built"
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
            let result = build(&worker).await;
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
                    tracing::warn!(error = ?e, "proactive hints failed");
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
            Some("案件と求人の数字を読んでいます。数分かかります。".into()),
        )),
    }
}
