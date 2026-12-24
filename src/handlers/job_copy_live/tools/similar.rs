//! この取引に近い顧客・職種の、弊社の応募獲得実績。
//!
//! 数字は媒体の週ごとの実績（表示・クリック・応募・費用）の直近 52 週。HubSpot の応募の記録は使わない
//! （2026年2〜3月の HRハッカーの記録が無いため）。
//!
//! 「近い」の決まり（仮。2026-12-24 の下調べの案）: 同じ職種・都道府県・雇用形態・業種・会社の人数・給与 ±15% から始め、
//! 他社が 5 社以上かつ 20 求人以上になるまで [`STEPS`] の順に 1 つずつ外す。職種は最後まで外さない。
//! 変えるときは、このファイルの定数だけを直す。
use super::*;

const MIN_COMPANIES: usize = 5;
const MIN_LISTINGS: usize = 20;
/// 給与の下限の幅。
const PAY_RANGE: f64 = 0.15;
/// 会社ごとの値を出すのに要る掲載の週数。短い掲載の 1 件で値が跳ねるのを防ぐ。
const MIN_COMPANY_WEEKS: u32 = 8;
/// 見出しの数字がこの倍率以上変わったら「決め方で変わる」と書く。
const SWING: f64 = 1.5;
/// 先回りの提案で外す順（雇用形態は外さない）。
const PROACTIVE_STEPS: [Relax; 5] = [
    Relax::Size,
    Relax::Pay,
    Relax::Industry,
    Relax::Region,
    Relax::Nation,
];
/// 外す順。
const STEPS: [Relax; 6] = [
    Relax::Size,
    Relax::Pay,
    Relax::Industry,
    Relax::Region,
    Relax::Employment,
    Relax::Nation,
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Relax {
    Size,
    Pay,
    Industry,
    /// 都道府県 → 地方
    Region,
    Employment,
    /// 地方 → 全国
    Nation,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct SimilarQuery {
    /// 取引の番号。
    pub(crate) deal_id: Option<String>,
    /// 会社名か取引名の一部（番号が無いとき）。
    pub(crate) deal_name: Option<String>,
    /// 職種。無ければ、その取引の求人で一番多い職種。
    pub(crate) occupation: Option<String>,
}

/// 求人のまとまりの実績。
#[derive(Clone, Debug, Default, PartialEq, Serialize, TS)]
pub(crate) struct SimilarStats {
    pub(crate) companies: usize,
    pub(crate) listings: usize,
    pub(crate) weeks: usize,
    pub(crate) impressions: usize,
    pub(crate) clicks: usize,
    pub(crate) applications: usize,
    pub(crate) cost_yen: usize,
    /// 求人 1 つを 4 週間出したときの応募の数。
    pub(crate) per4w: Option<f64>,
    /// 会社ごとの `per4w` の真ん中の値（掲載が 8 週以上ある会社だけ）と、その会社の数。
    pub(crate) company_median: Option<f64>,
    pub(crate) median_companies: usize,
    /// 応募が最多の会社の名前・応募の割合（%）と、その会社を除いた `per4w`。
    pub(crate) top_company: Option<String>,
    pub(crate) top_share_pct: Option<f64>,
    pub(crate) without_top: Option<f64>,
    /// 応募が 1 件以上あった求人の割合（%）。
    pub(crate) with_applications_pct: Option<f64>,
    pub(crate) yen_per_click: Option<f64>,
    pub(crate) yen_per_application: Option<f64>,
    /// クリックのうち応募になった割合（%）。
    pub(crate) application_rate_pct: Option<f64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct SimilarStep {
    /// この段で新しく外した条件。最初の段は「なし」。
    pub(crate) relaxed: String,
    pub(crate) stats: SimilarStats,
    pub(crate) adopted: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct SimilarCondition {
    pub(crate) name: String,
    /// この取引の値。
    pub(crate) value: String,
    /// 使った / 外した / この取引の値が分からない
    pub(crate) state: ConditionState,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConditionState {
    Used,
    Relaxed,
    Unknown,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub(crate) struct SimilarRow {
    pub(crate) id: String,
    pub(crate) url: String,
    pub(crate) company: String,
    pub(crate) occupation: Option<String>,
    pub(crate) place: Option<String>,
    pub(crate) employment: Option<String>,
    pub(crate) pay: Option<String>,
    pub(crate) weeks: usize,
    pub(crate) impressions: usize,
    pub(crate) clicks: usize,
    pub(crate) applications: usize,
    pub(crate) cost_yen: usize,
    pub(crate) active: bool,
    pub(crate) deal_url: String,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, TS)]
pub(crate) struct SimilarAnswer {
    /// 会社名で複数の取引が当たったとき。空でなければ数えていない。
    pub(crate) choices: Vec<AskChoice>,
    pub(crate) deal_id: String,
    pub(crate) deal_name: String,
    pub(crate) deal_url: String,
    pub(crate) company: String,
    pub(crate) owner: Option<String>,
    pub(crate) occupation: String,
    pub(crate) media: String,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) conditions: Vec<SimilarCondition>,
    pub(crate) steps: Vec<SimilarStep>,
    /// 他社の数が足りたか。false なら実績として答えない。
    pub(crate) enough: bool,
    /// 数字に使った段（足りなければ最後の段）。
    pub(crate) stats: SimilarStats,
    /// 次の段で見出しの数字が大きく変わるとき、その段。
    pub(crate) swing: Option<SimilarStep>,
    /// この取引自身・同じ会社の別の契約。
    pub(crate) own: SimilarStats,
    /// この取引の、もう片方の媒体（HRハッカー ⇔ AirWork）での同じ職種の実績。比べる数字には混ぜない。
    pub(crate) other_media: String,
    pub(crate) own_other: SimilarStats,
    pub(crate) same_corporation: SimilarStats,
    pub(crate) rows: Vec<SimilarRow>,
    pub(crate) notes: Vec<String>,
    pub(crate) listings_at: String,
}

/// 比べる求人 1 つ。
#[derive(Clone)]
struct Item<'a> {
    /// 索引の中の位置。
    pos: usize,
    row: &'a Listing,
    contract: Contract<'a>,
    /// 同じ会社かを見る鍵（法人番号 → 会社 → 取引）。
    company: String,
    year: YearPerf,
    employment: Option<&'static str>,
    pay: Option<(&'static str, f64)>,
}

fn region(pref: &str) -> Option<&'static str> {
    const REGIONS: [(&str, &str); 6] = [
        (
            "北海道・東北",
            "北海道 青森県 岩手県 宮城県 秋田県 山形県 福島県",
        ),
        ("関東", "茨城県 栃木県 群馬県 埼玉県 千葉県 東京都 神奈川県"),
        (
            "中部",
            "新潟県 富山県 石川県 福井県 山梨県 長野県 岐阜県 静岡県 愛知県",
        ),
        ("近畿", "三重県 滋賀県 京都府 大阪府 兵庫県 奈良県 和歌山県"),
        (
            "中国・四国",
            "鳥取県 島根県 岡山県 広島県 山口県 徳島県 香川県 愛媛県 高知県",
        ),
        (
            "九州・沖縄",
            "福岡県 佐賀県 長崎県 熊本県 大分県 宮崎県 鹿児島県 沖縄県",
        ),
    ];
    REGIONS
        .iter()
        .find(|(_, prefs)| prefs.split(' ').any(|p| p == pref))
        .map(|(name, _)| *name)
}
fn has(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| text.contains(w))
}
fn employment(row: &Listing) -> Option<&'static str> {
    let text = row.summary.employment.as_deref()?.trim();
    match text {
        "" => None,
        t if has(t, &["正社員", "full_time"]) => Some("正社員"),
        t if has(t, &["パート", "アルバイト", "part_time"]) => Some("パート・アルバイト"),
        _ => Some("契約・派遣など"),
    }
}
/// 給与の形と下限。年俸は月あたりにする。桁のおかしい値は使わない。
fn pay(row: &Listing) -> Option<(&'static str, f64)> {
    let digits: String = row
        .summary
        .salary_min
        .as_deref()?
        .chars()
        .filter(|c| *c != ',')
        .take_while(char::is_ascii_digit)
        .collect();
    let n: f64 = digits.parse().ok()?;
    let kind = row.summary.salary_kind.as_deref()?;
    if kind.contains('時') {
        return (700.0..=6000.0).contains(&n).then_some(("時給", n));
    }
    let n = if kind.contains('年') { n / 12.0 } else { n };
    (kind.contains(['月', '年']) && (100_000.0..=1_500_000.0).contains(&n)).then_some(("月給", n))
}
fn industry(deal: &Deal) -> Option<&'static str> {
    const TABLE: [(&str, &[&str]); 5] = [
        (
            "物流",
            &[
                "物流",
                "運送",
                "運輸",
                "倉庫",
                "配送",
                "輸送",
                "タクシー",
                "バス",
            ],
        ),
        (
            "製造",
            &["製造", "食品", "鉄鋼", "造船", "機械", "加工", "材料"],
        ),
        ("建設", &["建設", "建築", "土木", "工事", "設備"]),
        ("小売・卸", &["卸", "小売", "販売", "商業"]),
        (
            "サービス",
            &[
                "サービス",
                "飲食",
                "警備",
                "清掃",
                "ホテル",
                "医療",
                "介護",
                "福祉",
            ],
        ),
    ];
    let text = deal.profile.industry.as_deref()?;
    TABLE
        .iter()
        .find(|(_, words)| has(text, words))
        .map(|(name, _)| *name)
}
fn size(deal: &Deal) -> Option<&'static str> {
    Some(match deal.profile.employees? {
        0..=29 => "30名未満",
        30..=99 => "30〜99名",
        100..=299 => "100〜299名",
        _ => "300名以上",
    })
}
/// 一番多い値。同数なら先に出た方。
fn most<T: Copy + PartialEq>(values: impl Iterator<Item = T>) -> Option<T> {
    let mut counts: Vec<(T, usize)> = vec![];
    for v in values {
        match counts.iter_mut().find(|(x, _)| *x == v) {
            Some((_, n)) => *n += 1,
            None => counts.push((v, 1)),
        }
    }
    let top = counts.iter().map(|(_, n)| *n).max()?;
    counts.into_iter().find(|(_, n)| *n == top).map(|(v, _)| v)
}

fn stats(items: &[&Item], base: &Base) -> SimilarStats {
    #[derive(Default)]
    struct Sum {
        weeks: u64,
        apps: u64,
        name: String,
    }
    let mut all = SimilarStats {
        listings: items.len(),
        ..Default::default()
    };
    let mut by: BTreeMap<&str, Sum> = BTreeMap::new();
    let mut with = 0;
    for i in items {
        let y = &i.year;
        all.weeks += y.weeks as usize;
        all.impressions += y.impressions as usize;
        all.clicks += y.clicks as usize;
        all.applications += y.applications as usize;
        all.cost_yen += y.cost_yen as usize;
        with += usize::from(y.applications > 0);
        let sum = by.entry(&i.company).or_default();
        sum.weeks += u64::from(y.weeks);
        sum.apps += y.applications;
        if sum.name.is_empty() {
            sum.name = base.company(i.contract.deal);
        }
    }
    let ratio =
        |a: usize, b: usize, times: f64| (b > 0).then(|| round2(a as f64 / b as f64 * times));
    all.companies = by.len();
    all.per4w = ratio(all.applications, all.weeks, 4.0);
    all.with_applications_pct = ratio(with, items.len(), 100.0);
    all.yen_per_click = ratio(all.cost_yen, all.clicks, 1.0);
    all.yen_per_application = ratio(all.cost_yen, all.applications, 1.0);
    all.application_rate_pct = ratio(all.applications, all.clicks, 100.0);
    let mut rates: Vec<f64> = by
        .values()
        .filter(|s| s.weeks >= u64::from(MIN_COMPANY_WEEKS))
        .map(|s| s.apps as f64 / s.weeks as f64 * 4.0)
        .collect();
    all.median_companies = rates.len();
    all.company_median = median(&mut rates).map(round2);
    if let Some(top) = by
        .values()
        .max_by_key(|s| s.apps)
        .filter(|s| s.apps > 0 && by.len() > 1)
    {
        all.top_company = Some(top.name.clone());
        all.top_share_pct = ratio(top.apps as usize, all.applications, 100.0);
        all.without_top = ratio(
            all.applications - top.apps as usize,
            all.weeks - top.weeks as usize,
            4.0,
        );
    }
    all
}

/// この取引の、比べる条件。値が分からないものは None で、最初から使わない。
struct Target {
    kind: String,
    prefs: BTreeSet<String>,
    regions: BTreeSet<&'static str>,
    employment: Option<&'static str>,
    pay: Option<(&'static str, f64)>,
    industry: Option<&'static str>,
    size: Option<&'static str>,
}
impl Target {
    fn known(&self, step: Relax) -> bool {
        match step {
            Relax::Size => self.size.is_some(),
            Relax::Pay => self.pay.is_some(),
            Relax::Industry => self.industry.is_some(),
            Relax::Region => !self.prefs.is_empty(),
            Relax::Employment => self.employment.is_some(),
            Relax::Nation => !self.regions.is_empty(),
        }
    }
    fn fits(&self, item: &Item, off: &[Relax]) -> bool {
        let uses = |step: Relax| !off.contains(&step) && self.known(step);
        let deal = item.contract.deal;
        if uses(Relax::Size) && size(deal) != self.size
            || uses(Relax::Industry) && industry(deal) != self.industry
            || uses(Relax::Employment) && item.employment != self.employment
        {
            return false;
        }
        if uses(Relax::Pay) {
            let near = self
                .pay
                .zip(item.pay)
                .is_some_and(|((k, n), (kind, value))| {
                    k == kind && (value / n - 1.0).abs() <= PAY_RANGE + 1e-9
                });
            if !near {
                return false;
            }
        }
        let pref = item.row.prefecture.as_deref();
        if uses(Relax::Region) {
            pref.is_some_and(|p| self.prefs.contains(p))
        } else if uses(Relax::Nation) {
            pref.and_then(region)
                .is_some_and(|r| self.regions.contains(r))
        } else {
            true
        }
    }
}
fn relax_label(step: Relax) -> &'static str {
    match step {
        Relax::Size => "会社の人数",
        Relax::Pay => "給与",
        Relax::Industry => "業種",
        Relax::Region => "都道府県を地方に広げる",
        Relax::Employment => "雇用形態",
        Relax::Nation => "地方を全国に広げる",
    }
}
fn pay_label((kind, n): (&str, f64)) -> String {
    if kind == "時給" {
        format!("時給{}円", n.round())
    } else {
        format!("月給{}万円", (n / 1000.0).round() / 10.0)
    }
}
fn conditions(t: &Target, off: &[Relax]) -> Vec<SimilarCondition> {
    let join = |v: Vec<&str>| v.join("・");
    let prefs = join(t.prefs.iter().map(String::as_str).collect());
    let regions = join(t.regions.iter().copied().collect());
    let state = |step: Relax| {
        if !t.known(step) {
            ConditionState::Unknown
        } else if off.contains(&step) {
            ConditionState::Relaxed
        } else {
            ConditionState::Used
        }
    };
    let line = |name: &str, value: Option<String>, step: Relax| SimilarCondition {
        name: name.into(),
        value: value
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "分からない".into()),
        state: state(step),
    };
    let mut out = vec![
        SimilarCondition {
            name: "職種の区分".into(),
            value: t.kind.clone(),
            state: ConditionState::Used,
        },
        line("都道府県", Some(prefs), Relax::Region),
        line(
            "雇用形態",
            t.employment.map(str::to_owned),
            Relax::Employment,
        ),
        line("業種", t.industry.map(str::to_owned), Relax::Industry),
        line("給与の下限 ±15%", t.pay.map(pay_label), Relax::Pay),
        line("会社の人数", t.size.map(str::to_owned), Relax::Size),
    ];
    if off.contains(&Relax::Region) {
        out.insert(2, line("地方", Some(regions), Relax::Nation));
    }
    out
}

/// 取引 → 法人番号（コンサルKPI のシート）。読めなければ None（会社ごとに数える）。
async fn corporations() -> Option<HashMap<String, String>> {
    let cq = crate::handlers::call_quality::routes::cq_state().ok()?;
    cs::note_view(Some(cs::VIEW_WAIT)).await;
    let sheets = cs::load(&cq.client, &cq.store).await.ok()?;
    let map: HashMap<String, String> = cs::deals_all_of(&sheets.deal)
        .into_iter()
        .filter(|d| !d.houjin_resolved.trim().is_empty())
        .map(|d| (d.id, d.houjin_resolved))
        .collect();
    (!map.is_empty()).then_some(map)
}

/// 質問の取引を 1 つに決める。複数当たったら候補を返す。
fn find_deal<'a>(
    base: &'a Base,
    query: &SimilarQuery,
) -> Result<Result<&'a Deal, Vec<AskChoice>>, ToolError> {
    if let Some(id) = query.deal_id.as_deref() {
        return base.deal(id).map(Ok).ok_or_else(|| {
            ToolError::Cannot(format!(
                "取引 {id} は、納品管理に無いか、求人が結び付いていないため、職種や地域が分からず比べられません。"
            ))
        });
    }
    let Some(word) = query
        .deal_name
        .as_deref()
        .filter(|w| !normalize(w).is_empty())
    else {
        return Err(ToolError::Cannot(
            "どの取引に近い実績かが分かりません。取引の URL・番号・会社名のどれかを入れてください。".into(),
        ));
    };
    let all: Vec<&Deal> = base
        .index
        .deals
        .iter()
        .filter(|d| base.company_matches(d, word))
        .collect();
    let active = all.iter().any(|d| Base::active(d));
    let mut hits: Vec<&Deal> = all
        .into_iter()
        .filter(|d| Base::active(d) == active)
        .collect();
    hits.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    match hits.as_slice() {
        [] => Err(ToolError::Cannot(format!(
            "「{word}」に当たる取引が、求人の結び付いた納品管理の取引にありません。取引の URL か番号で聞いてください。"
        ))),
        [one] => Ok(Ok(one)),
        many => Ok(Err(many
            .iter()
            .take(20)
            .map(|d| AskChoice {
                id: d.id.clone(),
                label: d.name.clone().unwrap_or_else(|| base.company(d)),
                note: format!(
                    "{}・求人 {}件・{}",
                    base.company(d),
                    d.count,
                    if active { "契約中" } else { "契約終了" }
                ),
            })
            .collect())),
    }
}

pub(crate) async fn run(
    service: &JobReadService,
    query: &SimilarQuery,
) -> Result<SimilarAnswer, ToolError> {
    let base = Base::load(service).await?;
    let deal = match find_deal(&base, query)? {
        Ok(deal) => deal,
        Err(choices) => {
            return Ok(SimilarAnswer {
                choices,
                ..Default::default()
            })
        }
    };
    let (corporations, owners) = tokio::join!(corporations(), owner_todo::owners(service));
    let owner = owners?
        .into_iter()
        .find(|o| Some(o.id.as_str()) == deal.assignment.consultant.as_deref())
        .map(|o| o.name);
    compare(&base, deal, owner, query, corporations.as_ref(), None).map(|(answer, ..)| answer)
}

/// 先回りの提案（`proactive`）が使う、近い他社の選び方の結果。
pub(super) struct Picked {
    pub(super) media: &'static str,
    pub(super) kind: String,
    /// 近い他社の求人（索引の位置）。
    pub(super) pool: Vec<usize>,
    /// この取引の雇用形態（比べる相手も同じ雇用形態だけ）。分からなければ None。
    pub(super) employment: Option<&'static str>,
    /// 地方を全国に広げたか。
    pub(super) nationwide: bool,
    /// どこまで広げた比べか（カードに出す 1 行）。
    pub(super) scope: String,
}
/// 先回りの提案（`proactive`）用: この取引の媒体・職種と、近い他社の求人。
/// 雇用形態は外さない（[`PROACTIVE_STEPS`]）。`kinds` は索引の全求人の職種（`occupation::of`）。比べられなければ None。
pub(super) fn pool(
    base: &Base,
    deal: &Deal,
    kinds: &[Option<String>],
    kind: &str,
) -> Option<Picked> {
    let query = SimilarQuery {
        deal_id: Some(deal.id.clone()),
        ..Default::default()
    };
    // 直近 2 週にも数字のある求人だけで「近い他社」を選ぶ（もう出ていない求人で数をそろえない）。
    let since = last_sunday(today()) - Days::new(7);
    let (answer, media, pool, employment) =
        compare(base, deal, None, &query, None, Some((kinds, since, kind))).ok()?;
    let nationwide = answer
        .conditions
        .iter()
        .any(|c| c.name == "地方" && c.state == ConditionState::Relaxed);
    let used: Vec<String> = answer
        .conditions
        .iter()
        .filter(|c| c.state == ConditionState::Used)
        .map(|c| format!("{} {}", c.name, c.value))
        .collect();
    let off: Vec<&str> = answer
        .conditions
        .iter()
        .filter(|c| c.state != ConditionState::Used)
        .map(|c| c.name.as_str())
        .collect();
    let mut scope = format!("比べた近い他社: {}", used.join("・"));
    if nationwide {
        scope.push_str("・全国");
    }
    if !off.is_empty() {
        scope.push_str(&format!("（使っていない条件: {}）", off.join("・")));
    }
    Some(Picked {
        media,
        kind: answer.occupation,
        pool,
        employment,
        nationwide,
        scope,
    })
}
/// 求人の雇用形態（正社員 / パート・アルバイト / 契約・派遣など）。
pub(super) fn employment_of(row: &Listing) -> Option<&'static str> {
    employment(row)
}
/// 求人の給与の形と下限（月給か時給。年俸は月あたり）。
pub(super) fn pay_of(row: &Listing) -> Option<(&'static str, f64)> {
    pay(row)
}
pub(super) fn pay_text(p: (&str, f64)) -> String {
    pay_label(p)
}

fn compare(
    base: &Base,
    deal: &Deal,
    owner: Option<String>,
    query: &SimilarQuery,
    corporations: Option<&HashMap<String, String>>,
    kind_cache: Option<(&[Option<String>], NaiveDate, &str)>,
) -> Result<
    (
        SimilarAnswer,
        &'static str,
        Vec<usize>,
        Option<&'static str>,
    ),
    ToolError,
> {
    let company_key = |d: &Deal| {
        corporations
            .and_then(|m| m.get(&d.id))
            .map(|h| format!("法人{h}"))
            .or_else(|| base.company_id(d).map(|c| format!("会社{c}")))
            .unwrap_or_else(|| format!("取引{}", d.id))
    };
    let word = query
        .occupation
        .as_deref()
        .map(|w| occupation::core(w).unwrap_or_else(|| w.to_owned()));
    // この取引の求人。職種と媒体をここから決める。
    // 先回りの提案は、決めた職種の区分（`occupation::of`）の求人だけ。
    let mine: Vec<&Listing> = base
        .index
        .records
        .iter()
        .enumerate()
        .filter(|(_, r)| base.contract(r).is_some_and(|c| c.deal.id == deal.id))
        .filter(|(pos, r)| match kind_cache {
            Some((k, _, want)) => k[*pos].as_deref() == Some(want),
            None => word.as_deref().is_none_or(|w| occupation::matches(r, w)),
        })
        .map(|(_, r)| r)
        .collect();
    if mine.is_empty() {
        return Err(ToolError::Cannot(match &word {
            Some(w) => format!("この取引に「{w}」の求人が無いため、比べられません。"),
            None => "この取引を今の契約とする求人が無いため、職種や地域が分からず比べられません。"
                .into(),
        }));
    }
    let kinds: Vec<(String, &Listing)> = mine
        .iter()
        .filter_map(|r| Some((occupation::of(r)?, *r)))
        .collect();
    let live = |r: &Listing| r.perf.as_ref().and_then(|p| p.year);
    // 実績のある求人があれば、その中で一番多い職種。無ければ全部の求人から。
    let kind = most(
        kinds
            .iter()
            .filter(|(_, r)| live(r).is_some())
            .map(|(k, _)| k.as_str()),
    )
    .or_else(|| most(kinds.iter().map(|(k, _)| k.as_str())))
    .ok_or_else(|| {
        ToolError::Cannot(
            "この取引の求人の職種が、いまの区分では分けられないため、比べられません。".into(),
        )
    })?
    .to_owned();
    let same_kind: Vec<&Listing> = kinds
        .iter()
        .filter(|(k, _)| *k == kind)
        .map(|(_, r)| *r)
        .collect();
    let media = most(
        same_kind
            .iter()
            .filter(|r| live(r).is_some())
            .map(|r| r.media),
    )
    .or_else(|| most(same_kind.iter().map(|r| r.media)))
    .filter(|m| *m != "reclogi")
    .unwrap_or("hrh");

    let items_of = |media: &str| -> Vec<Item> {
        base.index
            .records
            .iter()
            .enumerate()
            .filter(|(_, r)| r.media == media)
            .filter_map(|(pos, row)| {
                let year = live(row)?;
                let same = match kind_cache {
                    Some((k, since, _)) => {
                        k[pos].as_deref() == Some(kind.as_str())
                            && row.perf.as_ref().is_some_and(|p| p.latest_end >= since)
                    }
                    None => occupation::of(row).as_deref() == Some(kind.as_str()),
                };
                same.then_some(())?;
                let contract = base.contract(row)?;
                Some(Item {
                    pos,
                    row,
                    contract,
                    company: company_key(contract.deal),
                    year,
                    employment: employment(row),
                    pay: pay(row),
                })
            })
            .collect()
    };
    let items = items_of(media);
    let other_media = if media == "hrh" { "airwork" } else { "hrh" };
    let own_other: Vec<Item> = items_of(other_media)
        .into_iter()
        .filter(|i| i.contract.deal.id == deal.id)
        .collect();
    let own_key = company_key(deal);
    let (ours, others): (Vec<&Item>, Vec<&Item>) = items.iter().partition(|i| i.company == own_key);
    let (own, sisters): (Vec<&Item>, Vec<&Item>) = ours
        .into_iter()
        .partition(|i| i.contract.deal.id == deal.id);

    // 条件は、実績のある求人から（無ければ、同じ職種の求人全部から）取る。
    let shape: Vec<&Listing> = if own.is_empty() {
        same_kind
    } else {
        own.iter().map(|i| i.row).collect()
    };
    let prefs: BTreeSet<String> = shape.iter().filter_map(|r| r.prefecture.clone()).collect();
    let pays: Vec<_> = shape.iter().filter_map(|r| pay(r)).collect();
    let target = Target {
        kind: kind.clone(),
        regions: prefs.iter().filter_map(|p| region(p)).collect(),
        prefs,
        employment: most(shape.iter().filter_map(|r| employment(r))),
        pay: most(pays.iter().map(|(k, _)| *k)).and_then(|kind| {
            let mut same: Vec<f64> = pays
                .iter()
                .filter(|(k, _)| *k == kind)
                .map(|(_, n)| *n)
                .collect();
            median(&mut same).map(|m| (kind, m))
        }),
        industry: industry(deal),
        size: size(deal),
    };
    // 先回りの提案では雇用形態を外さない（違う雇用形態と比べない）。
    let order: &[Relax] = if kind_cache.is_some() {
        &PROACTIVE_STEPS
    } else {
        &STEPS
    };
    let mut steps: Vec<SimilarStep> = vec![];
    let mut adopted: Option<usize> = None;
    let mut chosen: Vec<&Item> = vec![];
    for n in 0..=order.len() {
        let hits: Vec<&Item> = others
            .iter()
            .copied()
            .filter(|i| target.fits(i, &order[..n]))
            .collect();
        let stats = stats(&hits, base);
        let take =
            adopted.is_none() && stats.companies >= MIN_COMPANIES && stats.listings >= MIN_LISTINGS;
        if take {
            adopted = Some(n);
        }
        if take || (n == order.len() && adopted.is_none()) {
            chosen = hits;
        }
        steps.push(SimilarStep {
            relaxed: n
                .checked_sub(1)
                .map_or("なし（全部の条件を使う）", |i| {
                    relax_label(order[i])
                })
                .into(),
            stats,
            adopted: take,
        });
    }
    let at = adopted.unwrap_or(order.len());
    let swing = adopted
        .and_then(|n| steps.get(n + 1))
        .filter(|next| swings(&steps[at].stats, &next.stats))
        .cloned();
    let mut rows: Vec<SimilarRow> = chosen.iter().map(|i| row(i, base)).collect();
    rows.sort_by(|a, b| {
        b.applications
            .cmp(&a.applications)
            .then_with(|| a.id.cmp(&b.id))
    });
    let to = items
        .iter()
        .map(|i| i.year.to)
        .max()
        .unwrap_or_else(|| last_sunday(today()));

    let mut notes = vec![
        format!(
            "数字は {} の週ごとの実績です。表示が 1 回以上あった週だけを数えています。",
            if media == "hrh" { "HRハッカーから Indeed に出した求人" } else { "AirWork" }
        ),
        "費用は、無料の表示から来た応募も含めて割っています。".into(),
        "番号を変えて載せ直した求人は、別の求人として数えています。契約が終わった先の求人も入っています。".into(),
        "職種の区分は、求人の題名の言葉で自動で分けた仮のものです。".into(),
    ];
    if media == "airwork" {
        notes.insert(
            0,
            "AirWork の週ごとの実績は、2026年6〜8月の一部と10月以降だけです。HRハッカーとは数え方が違うため、混ぜていません。".into(),
        );
    }
    if corporations.is_none() {
        notes.insert(
            0,
            "法人番号の一覧を読めなかったため、同じ会社の別の営業所を「他社」に数えている場合があります。".into(),
        );
    }
    let pool: Vec<usize> = chosen.iter().map(|i| i.pos).collect();
    let answer = SimilarAnswer {
        choices: vec![],
        deal_id: deal.id.clone(),
        deal_name: deal.name.clone().unwrap_or_default(),
        deal_url: deal_url(&deal.id),
        company: base.company(deal),
        owner,
        occupation: kind,
        media: applied::media_label(media).into(),
        from: (to - Days::new(YEAR_DAYS - 1)).to_string(),
        to: to.to_string(),
        conditions: conditions(&target, &order[..at]),
        enough: adopted.is_some(),
        stats: steps[at].stats.clone(),
        swing,
        steps,
        own: stats(&own, base),
        other_media: applied::media_label(other_media).into(),
        own_other: stats(&own_other.iter().collect::<Vec<_>>(), base),
        same_corporation: stats(&sisters, base),
        rows,
        notes,
        listings_at: base.index.built_at.clone(),
    };
    Ok((answer, media, pool, target.employment))
}
/// 見出しの 2 つの数字のどちらかが `SWING` 倍以上、上か下に変わるか。
fn swings(a: &SimilarStats, b: &SimilarStats) -> bool {
    [
        (a.company_median, b.company_median),
        (a.without_top, b.without_top),
    ]
    .into_iter()
    .any(|pair| match pair {
        (Some(x), Some(y)) => {
            let (low, high) = (x.min(y), x.max(y));
            high > 0.0 && high >= low * SWING
        }
        _ => false,
    })
}
fn row(i: &Item, base: &Base) -> SimilarRow {
    SimilarRow {
        id: i.row.id.clone(),
        url: listing_url(&i.row.id),
        company: base.company(i.contract.deal),
        occupation: occupation::label(i.row).map(str::to_owned),
        place: i.row.summary.location.clone(),
        employment: i.employment.map(str::to_owned),
        pay: i.pay.map(pay_label),
        weeks: i.year.weeks as usize,
        impressions: i.year.impressions as usize,
        clicks: i.year.clicks as usize,
        applications: i.year.applications as usize,
        cost_yen: i.year.cost_yen as usize,
        active: i.contract.active,
        deal_url: deal_url(&i.contract.deal.id),
    }
}
