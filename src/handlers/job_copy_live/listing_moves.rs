//! 掲載の動き（直近7日）: 新しく公開された求人・公開が終わった求人・公開中に戻った求人・公開中が 0 件になった案件。
//!
//! 元は HubSpot の求人の状態 (`kyuujin_status`) の変更履歴。直近7日の変更の集計（recent_changes.rs）が同じ読み取りに
//! 項目を 1 つ足して持ち帰る。求人名・媒体・案件・会社・担当はメモリ上の一覧（索引）から付けるので、HubSpot の呼び出しは増えない。
//! HubSpot には書かない。
//!
//! 終了のほとんどは、媒体の記録に「非公開」「未掲載」と書いてあったもの（2026-12-23 に実データで確かめた）で、確定とする。
//! 取り込み側は「一覧から消えた」ことからも終了と判定し、これは後で取り消されることがある。そこで消えた求人だけは
//! - 終了の記録から CONFIRM_HOURS 時間は「確認待ち」。その間も後も終了のままで、取得が続いていれば「確定」。
//! - 取得が止まっている間は、確定にも「変化なし」にもせず「分からない」と出す。
//!   取得は HRハッカーは全体で 1 つ、AirWork はアカウントごとなので、止まったかもその単位（`Group`）で見る。
//!
//! 公開中に戻ったら終了の一覧から外し、「公開中に戻った」に終了と戻りの両方の日時を出す。
//! 非公開で作っておいた求人を初めて公開したものは、戻ったのではなく「新しく公開」。
//!
//! 終わった求人の多くは、番号を変えた載せ替えや、同じ案件の別の求人との入れ替え。`replaced` で分けて、
//! 代わりの無いものだけを確かめる対象にする。契約が終わった案件（`contract_over`）は対象に入れない。
use super::*;
use crate::handlers::job_copy_live::recent_changes::{
    StatusLog, StatusStep, ENDED, LIVE as LIVE_RAW,
};
use chrono::{DateTime, NaiveDate, Utc};

/// 終了と出てから確定にするまでの時間。AirWork の求人の取得は毎晩 1 回なので、2 回分にあたる。
pub(super) const CONFIRM_HOURS: i64 = 48;
/// 終了から公開中までがこの日数以内なら「公開中に戻った」、それより空いていれば「再び公開」として新しく公開に入れる。
const RETURN_DAYS: i64 = 14;
/// 公開中の求人を一覧で見ていない日数がこれ以上なら「確かめられていない」と数える。
const UNSEEN_DAYS: i64 = 7;
/// 公開中の求人が残っていないアカウントの取得が止まってからこの日数を過ぎたら、もう使っていないとみなして知らせない。
const UNUSED_DAYS: i64 = 30;
/// 同じ案件・同じ媒体で、終わる前後この時間以内に、同じ場所・近い職種の別の求人を公開していれば、入れ替えとみなす。
const SWAP_HOURS: i64 = 48;
/// 契約が終わったステージ（リクロジ_納品管理の解約済の 4 つと、請負契約_納品管理の「納品完了（全記事）」）。
/// HubSpot の「完了」の印は実態と合わない（「オプション」「基本料プラン」「1記事納品完了」が完了、「解約済（充足）」が未完了）ため、ID で見る。
const OVER_STAGES: [&str; 5] = [
    "1016664339",
    "90598807",
    "52016159",
    "52016158",
    "1082007429",
];
/// 「継続済」。終わりかどうかは、同じ会社の次の案件で決める（`successors`）。次の案件が無ければ、まだ契約中とみなす。
const CONTINUED_STAGE: &str = "66848546";
/// オプションの案件（「オプション（求人追加・一次対応）」「満了済オプション」）。契約そのものではないので、次の案件には選ばない。
const OPTION_STAGES: [&str; 2] = ["1049738304", "1281526627"];
const LIVE: &str = "掲載中";

/// 終わったことをどこまで確かめたか。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingEndState.ts")
)]
#[serde(rename_all = "snake_case")]
pub(super) enum ListingEndState {
    /// 終了と出てからまだ日が浅い。戻ることがある。
    Pending,
    /// 日を空けても終了のまま。
    Confirmed,
    /// 媒体の取得が止まっていて、終了のままかを確かめられない。
    Unknown,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingMoveStep.ts")
)]
pub(super) struct ListingMoveStep {
    at: String,
    label: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingMoveDeal.ts")
)]
pub(super) struct ListingMoveDeal {
    id: String,
    name: Option<String>,
    company: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingMove.ts")
)]
pub(super) struct ListingMove {
    id: String,
    title: Option<String>,
    /// 都道府県と市区町村。同じ求人名を見分けるために添える。
    place: Option<String>,
    #[ts(type = "'hrh' | 'airwork' | 'reclogi' | null")]
    media: Option<String>,
    deals: Vec<ListingMoveDeal>,
    /// この動きが記録された日時（UTC）。媒体で実際に変わったのは、この時刻か、それより前。
    at: String,
    /// 公開が終わった求人だけ。
    end_state: Option<ListingEndState>,
    /// 公開が終わった求人だけ。代わりの求人: same = 同じ題名・場所の求人が別の番号で掲載中（載せ替え）/
    /// other = 同じ案件・同じ媒体で、前後 SWAP_HOURS 時間以内に、同じ場所・近い職種の別の求人を公開（入れ替え）。
    /// null は代わりが見当たらない。
    #[ts(type = "'same' | 'other' | null")]
    replaced: Option<&'static str>,
    /// 初めて取り込んだときにもう公開中だった求人（前の状態が分からない）。
    first_seen: bool,
    /// 直近7日の前の状態と、直近7日の動き（古い順）。
    steps: Vec<ListingMoveStep>,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingZeroDeal.ts")
)]
pub(super) struct ListingZeroDeal {
    deal: ListingMoveDeal,
    /// 最後の公開中の求人が終わったと記録された日時（UTC）。
    at: String,
    end_state: ListingEndState,
    /// 直近7日に公開中でなくなった求人の数。
    ended: usize,
    /// 同じ会社名で掲載中の求人が、案件に結び付いていない媒体にあれば、その媒体。空は「無い」ではなく「分からない」。
    #[ts(type = "('jobgear' | 'bruru')[]")]
    elsewhere: Vec<String>,
    /// 同じ会社の、契約中のほかの案件で掲載中の求人の数。
    other_deals_live: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingSource.ts")
)]
pub(super) struct ListingSource {
    #[ts(type = "'hrh' | 'airwork' | 'reclogi' | 'jobgear' | 'bruru'")]
    pub(super) media: String,
    /// ok: 取得できている / partial: 一部のアカウントの取得が止まっている / stopped: 取得が止まっている /
    /// not_tracked: 取得はできているが、変化を比べる記録が無い /
    /// unread: 取得の結果（シート・求人ページ）を読めなかった / checking: 読んでいる途中
    #[ts(type = "'ok' | 'partial' | 'stopped' | 'not_tracked' | 'unread' | 'checking'")]
    pub(super) state: String,
    /// 最後に見た日（YYYY-MM-DD）。リクロジは求人ページを確かめた日。
    pub(super) last_seen: Option<String>,
    /// 担当の範囲で公開中の求人の数。HubSpot に無い媒体は null。
    pub(super) live: Option<usize>,
    /// そのうち、UNSEEN_DAYS 日以上、媒体の一覧で見ていない求人の数。
    pub(super) unseen: usize,
    /// AirWork だけ: 担当の範囲のアカウントの数。
    accounts: Option<usize>,
    /// 取得が止まっている（取れなかった）アカウントの数。ブルルは会社の数。
    stopped: usize,
    /// そのうち、最後に見た日が最も古いものの日付。
    stopped_last_seen: Option<String>,
    /// AirWork だけ: 取得が止まっているアカウントの会社名（分かるものだけ。ログインの ID は出さない）。
    stopped_companies: Vec<String>,
    /// リクロジだけ: 記録では掲載中だが、求人ページがもう無い求人の数。`live` には入れない。
    pages_gone: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingMoves.ts")
)]
pub(super) struct ListingMoves {
    published: Vec<ListingMove>,
    ended: Vec<ListingMove>,
    returned: Vec<ListingMove>,
    /// null は、契約中の案件かがまだ分からない（事業所の情報を読んでいる途中）。
    zero_deals: Option<Vec<ListingZeroDeal>>,
    /// 取得が止まっている所があり、0 件でも「動きなし」とは言えない。
    zero_unknown: bool,
    pub(super) sources: Vec<ListingSource>,
    #[ts(type = "number")]
    confirm_hours: i64,
    #[ts(type = "number")]
    unseen_days: i64,
}

fn label(value: &str) -> &'static str {
    match value {
        "公開中" => LIVE,
        "公開終了" => "掲載終了",
        "公開前" => "掲載前",
        _ => "不明",
    }
}
fn seen_day(row: &Listing) -> Option<NaiveDate> {
    crate::handlers::job_copy_live::listing_status::day(row.last_csv_detected_at.as_deref())?
        .parse()
        .ok()
}
/// 取得のまとまり。AirWork はアカウントごとにログインして取るので、止まるのもアカウント単位。
type Group<'a> = (&'static str, Option<&'a str>);
fn group(row: &Listing) -> Group<'_> {
    let account = row.account_id.as_deref();
    (row.media, account.filter(|_| row.media == "airwork"))
}
/// まとまりごとの最後に見た日（担当で絞らない全求人の最大）。
fn last_seen(records: &[Listing]) -> BTreeMap<Group<'_>, NaiveDate> {
    let mut out = BTreeMap::new();
    for row in records {
        if let Some(day) = seen_day(row) {
            let last = out.entry(group(row)).or_insert(day);
            *last = (*last).max(day);
        }
    }
    out
}
/// 取得が止まっているか。日数は `listing_status::stop_days`（媒体ごと）。
/// 取り込み側は差の無い回に「最後に見た日」を進めないことがあるため、1〜2 日では止まったと言わない。
fn stopped(media: &str, last: Option<&NaiveDate>, today: NaiveDate) -> bool {
    super::listing_status::import_stopped(media, last.copied(), today)
}
fn end_state(
    media: &str,
    ended_at: DateTime<Utc>,
    last: Option<&NaiveDate>,
    now: DateTime<Utc>,
) -> ListingEndState {
    if (now - ended_at).num_hours() < CONFIRM_HOURS {
        return ListingEndState::Pending;
    }
    // 終了と出た日より後の日にも、その媒体の求人を一覧で見ている = 取得は続いていて、終了のまま。
    let ended_on = owner_todo::today(ended_at);
    match last {
        Some(day) if *day > ended_on => ListingEndState::Confirmed,
        // 取り込みが動いていても、差の無い回は「最後に見た日」が進まない。止まったと言える日数までは待つ。
        Some(day) if !stopped(media, Some(day), owner_todo::today(now)) => ListingEndState::Pending,
        _ => ListingEndState::Unknown,
    }
}
/// 弱い方（分からない > 確認待ち > 確定）を残す。
fn weaker(a: ListingEndState, b: ListingEndState) -> ListingEndState {
    let rank = |s| match s {
        ListingEndState::Unknown => 2,
        ListingEndState::Pending => 1,
        ListingEndState::Confirmed => 0,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

/// 直近7日の動きの種類。日時は、その動きが記録された時刻。
#[derive(Debug, PartialEq)]
enum Kind {
    Published,
    Returned,
    Ended(DateTime<Utc>),
    /// 公開中でなくなったが、終了とは記録されていない（公開前に戻した）。
    Left(DateTime<Utc>),
    Other,
}
/// `seq` = 直近7日の前の状態と直近7日の変化（古い順）。「公開前」をはさんでも、公開中・公開終了の前後で判断する。
fn kind(seq: &[&StatusStep]) -> Kind {
    let Some(last) = seq.last() else {
        return Kind::Other;
    };
    let past = &seq[..seq.len() - 1];
    let was_live = past.iter().rposition(|s| s.value == LIVE_RAW);
    let since = &past[was_live.map_or(0, |i| i + 1)..];
    if last.value == LIVE_RAW {
        // 公開中でなくなった時刻。公開中だった記録が無ければ、非公開で作っておいた求人の初めての公開。
        return match was_live.and_then(|_| since.first()) {
            Some(left) if (last.at - left.at).num_days() < RETURN_DAYS => Kind::Returned,
            _ => Kind::Published,
        };
    }
    let Some(i) = was_live else {
        return Kind::Other;
    };
    match seq[i + 1..].iter().find(|s| s.value == ENDED) {
        Some(ended) => Kind::Ended(ended.at),
        None => Kind::Left(seq[i + 1].at),
    }
}
fn contract_over(deal: &Deal) -> bool {
    deal.stage
        .as_deref()
        .is_some_and(|stage| OVER_STAGES.contains(&stage))
}
/// 終わった契約とみなす「継続済」の案件 → 同じ会社の、いま契約中の案件（いくつもあれば一番新しいもの）。
/// 契約中の案件が無く、会社の一番新しい案件が解約済なら、次の契約も終わっているので None。
/// 一番新しい案件が「継続済」の会社の分は載せない（まだ契約中とみなす）。
/// HubSpot には同じ会社が二重に登録されていて、前後の契約が別々に付いていることがあるため、会社は名前でまとめる。
fn successors<'a>(
    deals: &'a [Deal],
    companies: Option<&home::CompanyMap>,
) -> BTreeMap<&'a str, Option<&'a str>> {
    let company_of = |deal: &Deal| {
        let map = companies?;
        let id = map.deal_company.get(&deal.id)?;
        let name = map.names.get(id).cloned().flatten();
        Some(name.map_or_else(|| id.clone(), |n| normalize(&n)))
    };
    let continued = |deal: &Deal| deal.stage.as_deref() == Some(CONTINUED_STAGE);
    // 作成日の順。後から入れ直して番号だけ新しい案件がある。同じ日なら番号の順。
    let order = |deal: &Deal| (deal.created_at.clone(), deal.id.parse::<u64>().unwrap_or(0));
    let mut by_company: BTreeMap<String, Vec<&Deal>> = BTreeMap::new();
    for deal in deals
        .iter()
        .filter(|d| is_delivery(d.pipeline.as_deref()))
        .filter(|d| {
            d.stage
                .as_deref()
                .is_none_or(|s| !OPTION_STAGES.contains(&s))
        })
    {
        if let Some(company) = company_of(deal) {
            by_company.entry(company).or_default().push(deal);
        }
    }
    let mut next = BTreeMap::new();
    for deals in by_company.values() {
        let open = deals
            .iter()
            .filter(|d| !contract_over(d) && !continued(d))
            .max_by_key(|d| order(d));
        let newest = deals.iter().max_by_key(|d| order(d));
        if open.is_some() || newest.is_some_and(|d| contract_over(d)) {
            let ids = deals.iter().filter(|d| continued(d));
            next.extend(ids.map(|d| (d.id.as_str(), open.map(|o| o.id.as_str()))));
        }
    }
    next
}
/// 求人名の終わりに近い言葉で決める、大まかな職種。「製造工場の一般事務」は事務。
/// 決めきれない求人名は None（入れ替えとはみなさず、人が確かめる側に残す）。
pub(super) fn job_kind(title: &str) -> Option<&'static str> {
    const KINDS: [(&str, &[&str]); 16] = [
        (
            "運転",
            &[
                "ドライバー",
                "運転",
                "配送",
                "配達",
                "集荷",
                "乗務員",
                "トレーラー",
                "パッカー車",
            ],
        ),
        (
            "倉庫",
            &[
                "倉庫",
                "ピッキング",
                "軽作業",
                "フォークリフト",
                "仕分け",
                "梱包",
                "検品",
            ],
        ),
        (
            "製造",
            &[
                "製造",
                "組立",
                "組み立て",
                "加工",
                "機械オペ",
                "溶接",
                "塗装",
                "包装",
                "工場内作業",
            ],
        ),
        ("品質", &["品質管理", "品質保証"]),
        ("営業", &["営業"]),
        (
            "事務",
            &[
                "事務",
                "営業サポート",
                "営業アシスタント",
                "経理",
                "総務",
                "受付",
                "電話対応",
                "データ入力",
            ],
        ),
        (
            "接客",
            &[
                "接客",
                "販売",
                "レジ",
                "フロア",
                "ホール",
                "カフェ",
                "運営スタッフ",
            ],
        ),
        ("調理", &["調理", "キッチン", "厨房", "栄養士"]),
        ("設備", &["点検", "メンテナンス", "整備", "保守", "修理"]),
        ("技術", &["エンジニア", "設計", "開発", "プログラマ"]),
        ("工事", &["工事", "施工", "現場監督", "土木", "大工"]),
        ("配車", &["配車", "運行管理"]),
        ("清掃", &["清掃", "クリーニング"]),
        ("介護", &["介護", "ヘルパー"]),
        ("看護", &["看護"]),
        ("警備", &["警備"]),
    ];
    let title: String = title.nfkc().collect();
    // 「（未経験歓迎）」などの添え書きは見ない。
    let (mut text, mut depth) = (String::new(), 0);
    for c in title.chars() {
        match c {
            '(' | '【' => depth += 1,
            ')' | '】' => depth = (depth - 1).max(0),
            c if depth == 0 => text.push(c),
            _ => {}
        }
    }
    KINDS
        .iter()
        .flat_map(|(kind, words)| words.iter().map(move |word| (kind, word)))
        // 同じ所で終わる言葉は長い方。
        .filter_map(|(kind, word)| Some((text.rfind(word)? + word.len(), word.len(), *kind)))
        .max()
        .map(|(_, _, kind)| kind)
}
/// `new` は `old` の代わりと言えるか: 同じ場所で、職種が近い。どちらかが分からなければ言えない。
fn stands_in(new: &Listing, old: &Listing) -> bool {
    let kind = |row: &Listing| row.title.as_deref().and_then(job_kind);
    let same_indeed = old.indeed_title.is_some() && old.indeed_title == new.indeed_title;
    place(old).is_some_and(|p| Some(normalize(&p)) == place(new).map(|p| normalize(&p)))
        && (same_indeed || kind(old).is_some_and(|k| Some(k) == kind(new)))
}
fn place(row: &Listing) -> Option<String> {
    let place = [&row.prefecture, &row.municipality]
        .map(|v| v.as_deref().unwrap_or(""))
        .concat();
    (!place.is_empty()).then_some(place)
}
/// 番号違いの同じ求人を探す鍵: 媒体・アカウント（店舗）・題名・場所。題名が無ければ探さない。
pub(super) type SameKey<'a> = (&'static str, Option<&'a str>, String, String);
pub(super) fn same_key(row: &Listing) -> Option<SameKey<'_>> {
    let title = normalize(row.title.as_deref()?);
    let place = place(row).unwrap_or_default();
    (!title.is_empty()).then(|| {
        (
            row.media,
            row.account_id.as_deref(),
            title,
            normalize(&place),
        )
    })
}
/// 会社名の突き合わせ用。表記の揺れ（株式会社・空白・全角半角）だけをそろえる。
pub(in crate::handlers::job_copy_live) fn company_key(name: &str) -> String {
    let mut key: String = name.nfkc().collect();
    for word in ["株式会社", "有限会社", "合同会社", "(株)", "(有)", "(同)"] {
        key = key.replace(word, "");
    }
    normalize(&key)
}

pub(super) struct Input<'a> {
    records: &'a [Listing],
    deals: &'a [Deal],
    index_at: DateTime<Utc>,
    logs: &'a [StatusLog],
    logs_at: DateTime<Utc>,
    /// 事業所の対応表。まだ無ければ None。
    companies: Option<&'a home::CompanyMap>,
    sheets: &'a Sheets,
    pages: &'a Pages,
    now: DateTime<Utc>,
}

/// `in_scope` = 選んだ担当の案件か。
pub(super) fn compute(input: &Input, in_scope: impl Fn(&str) -> bool) -> ListingMoves {
    let Input {
        records,
        logs,
        companies,
        now,
        ..
    } = *input;
    let today = owner_todo::today(now);
    let last = last_seen(records);
    let by_id: BTreeMap<&str, &Listing> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    let company_of = |deal: &str| companies.and_then(|m| m.deal_company.get(deal));
    let next = successors(input.deals, companies);
    // 契約中の、納品管理の案件。
    let contracts: Vec<&Deal> = input
        .deals
        .iter()
        .filter(|d| is_delivery(d.pipeline.as_deref()))
        .filter(|d| !contract_over(d) && !next.contains_key(d.id.as_str()))
        .collect();
    let contract_ids: BTreeSet<&str> = contracts.iter().map(|d| d.id.as_str()).collect();
    // 求人の契約中の案件。古い求人は前の契約（継続済）に結び付いたままのことがあるので、そのときは次の契約の案件で見る。
    let deals_of = |row: &Listing| -> BTreeSet<&str> {
        let ids = || row.deal_ids.iter().map(String::as_str);
        let direct: BTreeSet<&str> = ids()
            .filter_map(|id| contract_ids.get(id).copied())
            .collect();
        if direct.is_empty() {
            ids().filter_map(|id| *next.get(id)?).collect()
        } else {
            direct
        }
    };
    // そのうち、担当の範囲のもの。
    let deals: BTreeMap<&str, ListingMoveDeal> = contracts
        .iter()
        .filter(|d| in_scope(&d.id))
        .map(|d| {
            let company = companies.and_then(|m| {
                let id = m.deal_company.get(&d.id)?;
                m.names.get(id).cloned().flatten()
            });
            let deal = ListingMoveDeal {
                id: d.id.clone(),
                name: d.name.clone(),
                company,
            };
            (d.id.as_str(), deal)
        })
        .collect();
    // 索引より集計の方が新しければ、動いた求人は集計の状態を使う。
    let overlay: BTreeMap<&str, bool> = logs
        .iter()
        .filter(|_| input.logs_at >= input.index_at)
        .filter_map(|log| Some((log.id.as_str(), log.steps.last()?.value == LIVE_RAW)))
        .collect();
    let live_of = |row: &Listing| {
        // リクロジは状態を更新する仕組みが無いので、求人ページがあるかで見る。
        if row.media == "reclogi" && input.pages.gone.contains(&row.media_job_id) {
            return false;
        }
        overlay
            .get(row.id.as_str())
            .copied()
            .unwrap_or(row.publication_status.as_deref() == Some(LIVE))
    };

    // 載せ替えを見分けるための、今掲載中の求人と、直近に公開した求人（案件・媒体ごとの時刻）。
    let live_keys: BTreeSet<SameKey> = records
        .iter()
        .filter(|r| live_of(r))
        .filter_map(same_key)
        .collect();
    // 載せ替えた先の求人は、別の終わった求人の代わりには数えない。
    let moved_keys: BTreeSet<SameKey> = logs
        .iter()
        .filter_map(|log| by_id.get(log.id.as_str()))
        .filter(|r| !live_of(r))
        .filter_map(|r| same_key(r))
        .collect();
    type Opened<'a> = Vec<(DateTime<Utc>, &'a Listing)>;
    let mut opened: BTreeMap<(&str, &str), Opened> = BTreeMap::new();
    for log in logs {
        let seq: Vec<&StatusStep> = log.before.iter().chain(&log.steps).collect();
        let Some(row) = by_id
            .get(log.id.as_str())
            .filter(|r| live_of(r) && same_key(r).is_none_or(|key| !moved_keys.contains(&key)))
        else {
            continue;
        };
        if let (Kind::Published | Kind::Returned, Some(step)) = (kind(&seq), seq.last()) {
            for deal in deals_of(row) {
                opened
                    .entry((deal, row.media))
                    .or_default()
                    .push((step.at, row));
            }
        }
    }
    let replaced = |row: &Listing, at: DateTime<Utc>| {
        if same_key(row).is_some_and(|key| live_keys.contains(&key)) {
            return Some("same");
        }
        deals_of(row)
            .iter()
            .filter_map(|deal| opened.get(&(*deal, row.media)))
            .flatten()
            .any(|(t, new)| (*t - at).num_hours().abs() <= SWAP_HOURS && stands_in(new, row))
            .then_some("other")
    };
    let (mut published, mut ended, mut returned) = (vec![], vec![], vec![]);
    /// 直近7日に公開中でなくなった求人を案件ごとにまとめる。
    struct Left {
        at: DateTime<Utc>,
        state: ListingEndState,
        ended: usize,
        /// 番号を変えて載せ替えた求人がある（新しい求人は、翌朝まで案件に結び付かないことがある）。
        moved: bool,
    }
    let mut left: BTreeMap<&str, Left> = BTreeMap::new();
    for log in logs {
        let Some((row, step)) = by_id.get(log.id.as_str()).zip(log.steps.last()) else {
            continue;
        };
        // 集計のあとに作り直した索引と食い違う動きは、もう古い。
        if live_of(row) != (step.value == LIVE_RAW) {
            continue;
        }
        let mine: Vec<&ListingMoveDeal> = deals_of(row)
            .iter()
            .filter_map(|id| deals.get(id))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let seq: Vec<&StatusStep> = log.before.iter().chain(&log.steps).collect();
        let kind = kind(&seq);
        let mut entry = ListingMove {
            id: log.id.clone(),
            title: row.title.clone(),
            place: place(row),
            media: Some(row.media.to_owned()),
            deals: mine.iter().map(|d| (*d).clone()).collect(),
            at: step.at.to_rfc3339(),
            end_state: None,
            replaced: None,
            first_seen: seq.len() == 1,
            steps: seq
                .iter()
                .map(|s| ListingMoveStep {
                    at: s.at.to_rfc3339(),
                    label: label(&s.value).to_owned(),
                })
                .collect(),
        };
        match kind {
            Kind::Published => published.push(entry),
            Kind::Returned => returned.push(entry),
            Kind::Ended(at) | Kind::Left(at) => {
                let replaced = replaced(row, at);
                let state = if log.vanished != Some(false) {
                    end_state(row.media, at, last.get(&group(row)), now)
                } else if replaced.is_none() && at > input.index_at {
                    // 載せ替えた求人は、一覧（索引）を作り直すまで見えない。
                    ListingEndState::Pending
                } else {
                    ListingEndState::Confirmed
                };
                for deal in deals_of(row) {
                    if !deals.contains_key(deal) {
                        continue;
                    }
                    left.entry(deal)
                        .and_modify(|l| {
                            l.at = l.at.max(at);
                            l.state = weaker(l.state, state);
                            l.ended += 1;
                            l.moved |= replaced == Some("same");
                        })
                        .or_insert(Left {
                            at,
                            state,
                            ended: 1,
                            moved: replaced == Some("same"),
                        });
                }
                if kind == Kind::Ended(at) {
                    entry.at = at.to_rfc3339();
                    entry.end_state = Some(state);
                    entry.replaced = replaced;
                    ended.push(entry);
                }
            }
            Kind::Other => {}
        }
    }
    // 終わった求人の代わりに載せた新しい求人は、索引を作り直すまで見えない。索引がまだ公開中と言う間は、
    // 集計で終わっていても 0 件とは言わない（作り直した索引には、終了も新しい求人も入る）。
    let live_deals: BTreeSet<&str> = records
        .iter()
        .filter(|row| live_of(row) || row.publication_status.as_deref() == Some(LIVE))
        .flat_map(&deals_of)
        .collect();
    // 会社ごとの、契約中の案件に結び付いた掲載中の求人の数。
    let mut company_live: BTreeMap<&String, BTreeSet<&str>> = BTreeMap::new();
    for row in records.iter().filter(|r| live_of(r)) {
        for deal in deals_of(row) {
            if let Some(company) = company_of(deal) {
                company_live.entry(company).or_default().insert(&row.id);
            }
        }
    }
    let zero_deals = companies.map(|_| {
        let mut rows: Vec<ListingZeroDeal> = left
            .into_iter()
            .filter(|(id, l)| !live_deals.contains(id) && !l.moved)
            .filter_map(|(id, l)| {
                let deal = deals.get(id)?.clone();
                let key = deal.company.as_deref().map(company_key);
                Some(ListingZeroDeal {
                    elsewhere: input
                        .sheets
                        .iter()
                        .filter(|s| key.as_ref().is_some_and(|k| s.live_companies.contains(k)))
                        .map(|s| s.source.media.clone())
                        .collect(),
                    other_deals_live: company_of(id)
                        .and_then(|company| company_live.get(company))
                        .map_or(0, BTreeSet::len),
                    deal,
                    at: l.at.to_rfc3339(),
                    end_state: l.state,
                    ended: l.ended,
                })
            })
            .collect();
        rows.sort_by(|a, b| b.at.cmp(&a.at));
        rows
    });
    for rows in [&mut published, &mut ended, &mut returned] {
        rows.sort_by(|a, b| b.at.cmp(&a.at).then(a.id.cmp(&b.id)));
    }

    let mut sources = vec![];
    let mut zero_unknown = false;
    for media in ["hrh", "airwork", "reclogi"] {
        let mine: Vec<(&Listing, bool)> = records
            .iter()
            .filter(|r| r.media == media)
            .filter(|r| deals_of(r).iter().any(|d| deals.contains_key(d)))
            .map(|r| (r, live_of(r)))
            .collect();
        let live = mine.iter().filter(|(_, live)| *live).count();
        if media == "reclogi" {
            let pages_gone = mine
                .iter()
                .filter(|(r, _)| input.pages.gone.contains(&r.media_job_id))
                .filter(|(r, _)| r.publication_status.as_deref() == Some(LIVE))
                .count();
            if live + pages_gone > 0 {
                sources.push(ListingSource {
                    last_seen: input.pages.day.map(|day| day.to_string()),
                    live: Some(live),
                    pages_gone,
                    ..ListingSource::new(media, input.pages.state)
                });
            }
            continue;
        }
        // この担当に関わる取得のまとまり。公開中の求人が無くても、契約中の案件があり最近まで取れていたものは含める。
        let groups: BTreeSet<Group> = mine
            .iter()
            .filter(|(r, live)| {
                *live
                    || last
                        .get(&group(r))
                        .is_some_and(|day| (today - *day).num_days() <= UNUSED_DAYS)
            })
            .map(|(r, _)| group(r))
            .collect();
        let halted_groups: BTreeSet<&Group> = groups
            .iter()
            .filter(|g| stopped(media, last.get(g), today))
            .collect();
        let halted: Vec<Option<&NaiveDate>> = halted_groups.iter().map(|g| last.get(g)).collect();
        let stopped_companies: BTreeSet<String> = mine
            .iter()
            .filter(|(r, _)| media == "airwork" && halted_groups.contains(&group(r)))
            .flat_map(|(r, _)| deals_of(r))
            .filter_map(|d| deals.get(d)?.company.clone())
            .collect();
        let whole = last
            .iter()
            .filter(|((m, _), _)| *m == media)
            .map(|(_, day)| day)
            .max();
        let seen = groups.iter().filter_map(|g| last.get(g)).max().or(whole);
        let all =
            stopped(media, whole, today) || (!groups.is_empty() && halted.len() == groups.len());
        zero_unknown |= all || !halted.is_empty();
        sources.push(ListingSource {
            last_seen: seen.map(NaiveDate::to_string),
            live: Some(live),
            unseen: mine
                .iter()
                .filter(|(r, live)| {
                    *live && seen_day(r).is_none_or(|day| (today - day).num_days() >= UNSEEN_DAYS)
                })
                .count(),
            accounts: (media == "airwork").then_some(groups.len()),
            stopped: halted.len(),
            stopped_last_seen: halted.iter().flatten().min().map(|d| d.to_string()),
            stopped_companies: stopped_companies.into_iter().collect(),
            ..ListingSource::new(
                media,
                if all {
                    "stopped"
                } else if halted.is_empty() {
                    "ok"
                } else {
                    "partial"
                },
            )
        });
    }
    sources.extend(input.sheets.iter().map(|s| s.source.clone()));
    ListingMoves {
        published,
        ended,
        returned,
        zero_deals,
        zero_unknown,
        sources,
        confirm_hours: CONFIRM_HOURS,
        unseen_days: UNSEEN_DAYS,
    }
}

/// 応答に `moves` を足す。索引か状態の履歴がまだ無ければ `null`（画面は集計中と出す）。
pub(in crate::handlers::job_copy_live) async fn attach(
    service: &JobReadService,
    data: &mut Value,
    logs: Option<(Vec<StatusLog>, DateTime<Utc>)>,
    selection: Option<(&owner_todo::Snapshot, &owner_todo::OwnerQuery, &str)>,
) {
    data["moves"] = Value::Null;
    let index = service.listing_index.state.read().await.snapshot.clone();
    let (Some(index), Some((logs, logs_at))) = (index, logs) else {
        return;
    };
    let Ok(index_at) = DateTime::parse_from_rfc3339(&index.built_at) else {
        return;
    };
    let companies = home::cached_companies(service).await;
    let owner = selection.and_then(|(snapshot, query, email)| snapshot.selection(query, email).0);
    let moves = compute(
        &Input {
            records: &index.records,
            deals: &index.deals,
            index_at: index_at.with_timezone(&Utc),
            logs: &logs,
            logs_at,
            companies: companies.as_deref(),
            sheets: &sheets(),
            pages: &pages(service, &index.records),
            now: Utc::now(),
        },
        |deal| {
            selection.is_none_or(|(snapshot, query, _)| {
                snapshot.matches(deal, query.field(), owner.as_deref())
            })
        },
    );
    data["moves"] = json!(moves);
}

/// HubSpot に求人が無い媒体（アイデム・ブルル）の、毎朝の取得の結果。巡回のシートを読むだけ。
#[derive(Clone)]
struct SheetMedia {
    source: ListingSource,
    /// 掲載中の求人がある会社（`company_key`）。画面には出さない。
    live_companies: BTreeSet<String>,
}
type Sheets = Vec<SheetMedia>;
impl ListingSource {
    fn new(media: &str, state: &str) -> Self {
        Self {
            media: media.to_owned(),
            state: state.to_owned(),
            last_seen: None,
            live: None,
            unseen: 0,
            accounts: None,
            stopped: 0,
            stopped_last_seen: None,
            stopped_companies: vec![],
            pages_gone: 0,
        }
    }
}
/// リクロジの求人ページを開いて確かめた結果。ページが無い（404・410）＝掲載が終わった。
#[derive(Clone, Debug, PartialEq)]
struct Pages {
    /// ok / unread / checking（`ListingSource::state`）。
    state: &'static str,
    day: Option<NaiveDate>,
    /// ページが無かった求人の、媒体の求人 ID。
    gone: BTreeSet<String>,
}
impl Pages {
    fn new(state: &'static str) -> Self {
        Self {
            state,
            day: None,
            gone: BTreeSet::new(),
        }
    }
    /// 前に確かめた回でページが無かった求人。一度も確かめていなければ（起動の直後・失敗だけのとき）None。
    fn known(&self) -> Option<&BTreeSet<String>> {
        self.day.map(|_| &self.gone)
    }
}
const PAGES_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const PAGES_FAILURE_TTL: Duration = Duration::from_secs(60 * 60);
/// 前に確かめた回から、この件数以上、かつ残っていたページの 1/PAGES_LOST_SHARE を超えて無くなっていたら、
/// 求人が終わったのではなく媒体の側の変化（URL の形が変わった・保守中）とみなして数えない。
const PAGES_LOST_MIN: usize = 5;
const PAGES_LOST_SHARE: usize = 3;
/// 1 回に見るのは掲載中の求人だけ。1 秒に 1 件まで。
const PAGES_MAX: usize = 500;
const PAGE_GAP: Duration = Duration::from_secs(1);
#[derive(Default)]
struct PagesCache {
    done: Option<(std::time::Instant, Arc<Pages>)>,
    running: bool,
}

/// 手元の結果をすぐ返し、期限が切れていれば裏で確かめ直す（表示を待たせない）。
fn pages(service: &JobReadService, records: &[Listing]) -> Arc<Pages> {
    static CACHE: std::sync::Mutex<PagesCache> = std::sync::Mutex::new(PagesCache {
        done: None,
        running: false,
    });
    fn lock() -> std::sync::MutexGuard<'static, PagesCache> {
        CACHE.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// 途中で落ちても、次の要求でまた始められるようにする。
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            lock().running = false;
        }
    }
    let mut cache = lock();
    let fresh = cache.done.as_ref().is_some_and(|(at, pages)| {
        let ttl = if pages.state == "ok" {
            PAGES_TTL
        } else {
            PAGES_FAILURE_TTL
        };
        at.elapsed() < ttl
    });
    if !fresh && !cache.running {
        cache.running = true;
        let rows: Vec<(String, String)> = records
            .iter()
            .filter(|r| r.media == "reclogi" && r.publication_status.as_deref() == Some(LIVE))
            .map(|r| (r.id.clone(), r.media_job_id.clone()))
            .take(PAGES_MAX)
            .collect();
        let mut service = service.clone();
        service.hs = service.hs.background();
        tokio::spawn(async move {
            let _running = Running;
            let before = lock().done.as_ref().map(|d| d.1.clone());
            let known = before.as_ref().and_then(|pages| pages.known());
            let read = read_pages(&service, &rows, known, PAGE_GAP).await;
            let mut cache = lock();
            let next = match (read, &cache.done) {
                (Ok(gone), _) => Pages {
                    day: Some(owner_todo::today(Utc::now())),
                    gone,
                    ..Pages::new("ok")
                },
                // 読めなかった回は、前に確かめた結果を日付ごと残す。
                (Err(why), before) => {
                    tracing::warn!("掲載の動き: リクロジの求人ページを確かめられなかった（{why}）");
                    before
                        .as_ref()
                        .map(|(_, pages)| Pages {
                            state: "unread",
                            ..(**pages).clone()
                        })
                        .unwrap_or_else(|| Pages::new("unread"))
                }
            };
            cache.done = Some((std::time::Instant::now(), Arc::new(next)));
        });
    }
    cache
        .done
        .as_ref()
        .map_or_else(|| Arc::new(Pages::new("checking")), |d| d.1.clone())
}
/// `rows` = (HubSpot の求人 ID, 媒体の求人 ID)。`known` = 前の回でページが無かった求人（`Pages::known`）。ログインはしない。403・429 で弾かれたら、そこで止める（回避しない）。
async fn read_pages(
    service: &JobReadService,
    rows: &[(String, String)],
    known: Option<&BTreeSet<String>>,
    gap: Duration,
) -> Result<BTreeSet<String>, &'static str> {
    let ids: Vec<String> = rows.iter().map(|(id, _)| id.clone()).collect();
    let urls: BTreeMap<String, String> = service
        .batch("0-420", &ids, &["url_reclogi"])
        .await
        .map_err(|_| "HubSpot から URL を読めない")?
        .into_iter()
        .filter_map(|r| Some((r.id.clone(), r.value("url_reclogi")?.trim().to_owned())))
        .collect();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // 名乗らない要求は、このサイトでは 403 になる。
        .user_agent("listing-check/1.0")
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| "HTTP の準備に失敗")?;
    let (mut gone, mut read) = (BTreeSet::new(), 0);
    for (id, job) in rows {
        // その求人のページと分かる URL だけを開く。
        let Some(url) = urls.get(id).filter(|u| {
            u.trim_end_matches('/')
                .ends_with(&format!("/job-data/{job}"))
        }) else {
            continue;
        };
        if let Ok(reply) = client.get(url).send().await {
            match reply.status().as_u16() {
                403 | 429 => return Err("媒体に弾かれた"),
                404 | 410 => {
                    gone.insert(job.clone());
                    read += 1;
                }
                200 => read += 1,
                // 一時的な失敗は決めない。
                _ => {}
            }
        }
        tokio::time::sleep(gap).await;
    }
    // ほとんど開けなかった回は、求人ではなく通信や媒体の側の問題。
    if read * 2 < rows.len() {
        return Err("開けないページが多い");
    }
    // 前の回が無ければ、前から無かったのか新しく無くなったのか分からないので、数えない。
    // ただし 1 件もページが無い回は、媒体の側の変化とみなす。
    let Some(known) = known else {
        return if gone.len() >= PAGES_LOST_MIN && gone.len() == read {
            Err("どのページも無い")
        } else {
            Ok(gone)
        };
    };
    let lost = gone.difference(known).count();
    let left = read - (gone.len() - lost);
    if lost >= PAGES_LOST_MIN && lost * PAGES_LOST_SHARE > left {
        return Err("一度に多くのページが無くなった");
    }
    Ok(gone)
}
const SHEET_TTL: Duration = Duration::from_secs(30 * 60);
const SHEET_FAILURE_TTL: Duration = Duration::from_secs(5 * 60);
const SHEET_TIMEOUT: Duration = Duration::from_secs(20);
#[derive(Default)]
struct SheetCache {
    /// 読み終えた時刻・読めたか・中身。
    done: Option<(std::time::Instant, bool, Arc<Sheets>)>,
    started: Option<std::time::Instant>,
}

/// 手元の結果をすぐ返し、期限が切れていれば裏で読み直す（表示を待たせない）。
fn sheets() -> Arc<Sheets> {
    static CACHE: std::sync::Mutex<SheetCache> = std::sync::Mutex::new(SheetCache {
        done: None,
        started: None,
    });
    let lock = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let mut cache = lock();
    let fresh = cache
        .done
        .as_ref()
        .is_some_and(|(at, ok, _)| at.elapsed() < if *ok { SHEET_TTL } else { SHEET_FAILURE_TTL });
    // 途中で落ちても、打ち切りの倍の時間でまた始められる。
    let running = cache
        .started
        .is_some_and(|at| at.elapsed() < SHEET_TIMEOUT * 2);
    if !fresh && !running {
        cache.started = Some(std::time::Instant::now());
        tokio::spawn(async move {
            let read = tokio::time::timeout(SHEET_TIMEOUT, read_sheets())
                .await
                .unwrap_or_else(|_| Err("時間切れ".into()));
            if let Err(e) = &read {
                tracing::warn!("掲載の動き: 巡回のシートを読めなかった（{e}）");
            }
            let ok = read.is_ok();
            let rows = read.unwrap_or_else(|_| placeholder("unread"));
            let mut cache = lock();
            cache.done = Some((std::time::Instant::now(), ok, Arc::new(rows)));
            cache.started = None;
        });
    }
    cache
        .done
        .as_ref()
        .map_or_else(|| Arc::new(placeholder("checking")), |d| d.2.clone())
}
fn placeholder(state: &str) -> Sheets {
    ["jobgear", "bruru"]
        .map(|media| SheetMedia {
            source: ListingSource::new(media, state),
            live_companies: BTreeSet::new(),
        })
        .into()
}
/// 「アイデム 取得」「ブルル 取得」の先頭 4 列と、専用PC の「アイデム 元データ」の取得日時の行。無いタブは空。
async fn read_sheets() -> Result<Sheets, String> {
    use super::super::jobgear_patrol::SOURCE_TAB;
    use super::super::listing_fix_list::{self as fix, BRURU_TAB, JOBGEAR_TAB};
    let sheet = std::env::var("LISTING_PATROL_SHEET_ID")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or("LISTING_PATROL_SHEET_ID が未設定")?;
    let sa = crate::handlers::portal_test::google::GoogleSa::from_env_var("GOOGLE_SA_KEY_B64")
        .ok_or("GOOGLE_SA_KEY_B64 を読めない")?;
    let metas = fix::sheets_meta(&sa, sheet.trim()).await?;
    let mut tabs = [vec![], vec![], vec![]];
    for (rows, (tab, cells)) in tabs.iter_mut().zip([
        (JOBGEAR_TAB, "A2:D"),
        (BRURU_TAB, "A2:D"),
        (SOURCE_TAB, "A1:B1"),
    ]) {
        if metas
            .iter()
            .any(|m| m["properties"]["title"].as_str() == Some(tab))
        {
            *rows = fix::read_range(&sa, sheet.trim(), tab, cells).await?;
        }
    }
    let today = owner_todo::today(Utc::now());
    let [jobgear, bruru, source] = tabs;
    Ok(vec![
        sheet_media("jobgear", &jobgear, source.first(), today),
        sheet_media("bruru", &bruru, None, today),
    ])
}
/// `rows` = 取得のタブの行（取得日時・会社名・求人ID・状態）。求人ID が空の行は、取れなかった理由の行。
/// 「見た日」にするのは、求人を 1 件でも取れた日だけ。
/// `source` = 専用PC が写した CSV の取得日時の行（「取得日時」, 日時）。
fn sheet_media(
    media: &str,
    rows: &[Vec<String>],
    source: Option<&Vec<String>>,
    today: NaiveDate,
) -> SheetMedia {
    let cell = |row: &Vec<String>, i: usize| {
        row.get(i)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let day = |text: Option<String>| text?.get(..10)?.parse::<NaiveDate>().ok();
    let fetched = |row: &&Vec<String>| cell(row, 2).is_some();
    let last = rows
        .iter()
        .filter(fetched)
        .filter_map(|r| day(cell(r, 0)))
        .max()
        .max(source.and_then(|r| day(cell(r, 1))));
    let any = rows.iter().any(|r| fetched(&r));
    let failed: BTreeSet<String> = rows
        .iter()
        .filter(|r| !fetched(r))
        .filter_map(|r| cell(r, 1))
        .collect();
    let state = if !any || stopped(media, last.as_ref(), today) {
        "stopped"
    } else {
        "not_tracked"
    };
    let live_companies = rows
        .iter()
        // 止まっている間の古い行からは「掲載中」と言わない。
        .filter(|r| state != "stopped" && fetched(r))
        .filter(|r| cell(r, 3).is_some_and(|v| v == LIVE || v == LIVE_RAW))
        .filter_map(|r| cell(r, 1))
        .map(|name| company_key(&name))
        .filter(|key| !key.is_empty())
        .collect();
    SheetMedia {
        source: ListingSource {
            last_seen: last.map(|d| d.to_string()),
            stopped: failed.len(),
            ..ListingSource::new(media, state)
        },
        live_companies,
    }
}

#[cfg(test)]
#[path = "listing_moves_tests.rs"]
mod tests;
