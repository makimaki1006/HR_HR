//! `GET /api/crm/call-queue/company-notices?ids=…` (架電一覧の行に添える、同じ会社の取引の注意。D284・D285)。
//!
//! - 架電一覧は、同じ会社の別の取引に架電禁止・ブロックの印があっても外さない。印があることを行と、取引を開いた画面に出す。
//!   その取引そのものに印があるものは、今までどおり一覧に出さない (`call_queue::stopped`)。
//! - 一覧の応答とは別の口にして、行は待たせない。画面は、この口が返るまで「確かめています」と出す。
//! - 読めなかった・読み切れなかったことは、必ず文にして返す (印が無いことと取り違えない)。
//! - HubSpot は読むだけ。Search は使わない。1 回 (最大 50 件) につき、関連 2 回と取引のまとめ読み (100 件ごとに 1 回)。
//!   会社ごとの答えを 10 分控える。1 社で見る取引は [`MAX_DEALS_PER_COMPANY`] 件、1 回で読むのは
//!   [`MAX_DEALS_PER_REQUEST`] 件まで。超えたら「確かめきれていません」と返す。
//! - 2 件以上 (一覧の行) は背景の優先度、1 件 (開いた取引) は画面の優先度で読む。

use std::collections::{BTreeSet, VecDeque};
use std::sync::MutexGuard;

use futures::StreamExt;

use super::*;
use crate::flow::drafts::winback::{is_contracted, is_suspect, soft_block_name, OTHER_PROPS};
use crate::flow::rules::NoCallStage;
use crate::flow::worker::FlowState;

/// 会社ごとの答えを控える時間
const NOTICE_TTL: Duration = Duration::from_secs(10 * 60);
const NOTICE_MAX: usize = 4_000;
/// 1 社で見る取引の上限 (新しい ID から)。超えた会社は「確かめきれていません」
pub(super) const MAX_DEALS_PER_COMPANY: usize = 300;
/// 1 回の要求で読む取引の上限
pub(super) const MAX_DEALS_PER_REQUEST: usize = 1_500;
/// まとめ読みを同時に走らせる数
const READS_AT_ONCE: usize = 3;
/// 1 行に返す、印のある取引の上限 (件数は全部を返す)
const MAX_MARKS: usize = 5;

/// 本社でまとめて話しているステージ (アポ前の本社一括管理・リクロジエージェントの本社一括 2 つ・BPO の管理の本社一括)
const HQ_STAGES: &[&str] = &["973220404", "4766373578", "1025346953", "1095544634"];

/// 印のある、同じ会社の別の取引
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct CompanyNoticeDeal {
    /// 取引の名前。見られない人・名前の無い取引は null
    pub name: Option<String>,
    /// 印の種類 (架電禁止理由・ブロック・架電禁止先・担当者ブロック・着信拒否 など)
    pub kinds: Vec<String>,
    /// HubSpot で開くリンク。見られない人には null
    pub url: Option<String>,
}

/// 取引 1 件に添える、同じ会社の注意
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct CompanyNotice {
    pub deal_id: String,
    /// 同じ会社の別の取引に、架電禁止・ブロックの印がある
    pub blocked: bool,
    /// 読み取りに失敗していない (false のときは、もう一度読むと変わることがある)
    pub read: bool,
    /// 添える文 (大事な順)。確かめ終えて何も無ければ空
    pub notices: Vec<String>,
    /// 印のある取引 (最大 5 件)
    pub deals: Vec<CompanyNoticeDeal>,
    /// 印のある取引の件数 (`deals` に入れなかった分も含む)
    pub deals_total: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct CompanyNoticesResponse {
    pub items: Vec<CompanyNotice>,
}

/// 印のある取引 1 件
#[derive(Debug, Clone)]
struct Marked {
    id: String,
    name: Option<String>,
    /// 架電禁止・ブロックの印。空なら `soft` だけ
    hard: Vec<String>,
    /// 本部一括・リスト被り・本社一括
    soft: Vec<String>,
}

/// 1 社の答え
#[derive(Debug, Default)]
pub(super) struct CompanyMarks {
    /// 会社に付いた取引 (書き込みの後に、その会社の控えを捨てるため)
    deals: HashSet<String>,
    marked: Vec<Marked>,
    contracted: Vec<String>,
    suspect: Vec<String>,
    /// 取引が多く、全部は見ていない
    cut: bool,
    /// 読み取りに失敗した分がある (控えない)
    failed: bool,
}

/// 会社ごとの答えの控え。架電一覧と、書き込みの再送 worker が同じものを使う
pub struct NoticeCache {
    /// 取引 → 会社
    companies: TtlCache<String, Arc<Vec<String>>>,
    marks: TtlCache<String, Arc<CompanyMarks>>,
    written: Mutex<Written>,
}

/// 覚えておく書き込みの数
const WRITTEN_MAX: usize = 1_000;

/// 最近書き込んだ取引。読んでいる間に書き込まれた取引が付いた会社の答えは控えない
#[derive(Default)]
struct Written {
    /// 書き込みのたびに進む番号
    last: u64,
    /// (番号, 取引)。古い順
    deals: VecDeque<(u64, String)>,
    /// この番号までの書き込みは、もう覚えていない
    dropped: u64,
}

impl Written {
    /// `since` より後に、`deals` のどれかを書き込んだか (覚えていない分があれば、書き込んだとみなす)
    fn touched(&self, since: u64, deals: &HashSet<String>) -> bool {
        since < self.dropped
            || self
                .deals
                .iter()
                .rev()
                .take_while(|(n, _)| *n > since)
                .any(|(_, d)| deals.contains(d))
    }
}

impl std::fmt::Debug for NoticeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoticeCache")
            .field("companies", &self.marks.len())
            .finish()
    }
}

impl Default for NoticeCache {
    fn default() -> Self {
        Self {
            companies: TtlCache::new(NOTICE_TTL, NOTICE_MAX),
            marks: TtlCache::new(NOTICE_TTL, NOTICE_MAX),
            written: Mutex::default(),
        }
    }
}

impl NoticeCache {
    /// 本番で共有する 1 つ (プロセス内)
    pub fn shared() -> Arc<Self> {
        static SHARED: std::sync::OnceLock<Arc<NoticeCache>> = std::sync::OnceLock::new();
        SHARED.get_or_init(Arc::default).clone()
    }

    /// この取引が付いた会社の控えを捨てる (書き込みの後)
    pub(crate) fn forget_deal(&self, deal: &str) {
        let mut w = self.written();
        w.last += 1;
        let n = w.last;
        w.deals.push_back((n, deal.to_string()));
        if w.deals.len() > WRITTEN_MAX {
            if let Some((n, _)) = w.deals.pop_front() {
                w.dropped = n;
            }
        }
        // 控えに入れる側 (`keep`) と同じ鍵の中で捨てる
        self.marks.remove_if(|m| m.deals.contains(deal));
    }

    fn written(&self) -> MutexGuard<'_, Written> {
        self.written.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 読み始めの番号 (`keep` に渡す)
    fn started(&self) -> u64 {
        self.written().last
    }

    /// 読んだ答えを控える。読み始めた後に、その会社の取引が書き込まれていれば控えない
    fn keep(&self, company: &str, m: &Arc<CompanyMarks>, started: u64) {
        let w = self.written();
        if !m.failed && !m.deals.is_empty() && !w.touched(started, &m.deals) {
            self.marks.insert(company.to_string(), m.clone());
        }
    }

    /// 取引 `deals` が付いた会社の控えを入れる
    #[cfg(test)]
    pub(crate) fn put_for_test(&self, company: &str, deals: &[&str]) {
        let m = CompanyMarks {
            deals: deals.iter().map(|d| d.to_string()).collect(),
            ..CompanyMarks::default()
        };
        self.marks.insert(company.into(), Arc::new(m));
    }

    #[cfg(test)]
    pub(crate) fn has_for_test(&self, company: &str) -> bool {
        self.marks.get(&company.to_string()).is_some()
    }
}

/// ステージの名前から、印の種類の名前
fn stage_kind(label: &str) -> &'static str {
    if label.contains("担当者ブロック") {
        "担当者ブロック"
    } else if label.contains("着信拒否") {
        "着信拒否"
    } else if label.contains("架電禁止先") {
        "架電禁止先"
    } else {
        "架電禁止のステージ"
    }
}

/// 取引の印 (D278 と同じ決まり)。無ければ None
fn marks_of(d: &HubSpotRecord, no_call: &[NoCallStage]) -> Option<Marked> {
    let (mut hard, mut soft) = (Vec::new(), Vec::new());
    if nz(d, "bpo_3").is_some() {
        hard.push("架電禁止理由");
    }
    if let Some(v) = nz(d, "bpo_4") {
        match soft_block_name(&v) {
            Some(name) => soft.push(name),
            None => hard.push("ブロック"),
        }
    }
    if nz(d, FORBIDDEN_PROP).is_some() {
        hard.push("架電禁止先");
    }
    if let Some(stage) = nz(d, "dealstage") {
        if let Some(s) = no_call.iter().find(|s| s.stage_id == stage) {
            let kind = stage_kind(&s.stage);
            if !hard.contains(&kind) {
                hard.push(kind);
            }
        }
        if HQ_STAGES.contains(&stage.as_str()) {
            soft.push("本社一括");
        }
    }
    let owned = |v: Vec<&str>| v.into_iter().map(String::from).collect::<Vec<_>>();
    (!hard.is_empty() || !soft.is_empty()).then(|| Marked {
        id: d.id.clone(),
        name: nz(d, "dealname"),
        hard: owned(hard),
        soft: owned(soft),
    })
}

/// 会社ごとに、見る取引を決める。取引の少ない会社から入れ、1 回の上限を超えた会社は見ない (`None`)
fn plan(
    pages: &HashMap<String, crate::hubspot::client::AssociationPage>,
) -> Vec<(String, Option<Vec<String>>)> {
    let mut companies: Vec<_> = pages.iter().collect();
    companies.sort_by_key(|(id, p)| (p.ids.len(), (*id).clone()));
    let mut want: HashSet<&String> = HashSet::new();
    companies
        .into_iter()
        .map(|(id, p)| {
            let mut ids: Vec<&String> = p.ids.iter().collect();
            ids.sort_by_key(|d| std::cmp::Reverse((d.len(), (*d).clone())));
            ids.dedup();
            ids.truncate(MAX_DEALS_PER_COMPANY);
            let added = ids.iter().filter(|d| !want.contains(*d)).count();
            if want.len() + added > MAX_DEALS_PER_REQUEST {
                return (id.clone(), None);
            }
            want.extend(ids.iter().copied());
            (id.clone(), Some(ids.into_iter().cloned().collect()))
        })
        .collect()
}

/// 会社ごとの印を読む。読めなかった会社は `failed` を立てて返す
async fn read_marks(
    client: &HubSpotClient,
    companies: &[String],
    no_call: &[NoCallStage],
) -> HashMap<String, CompanyMarks> {
    let pages = match client
        .batch_association_id_pages("companies", "deals", companies)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                error_kind = e.error_kind(),
                "company notice: deals of companies unavailable"
            );
            HashMap::new()
        }
    };
    let plans = plan(&pages);
    let mut want: Vec<String> = plans
        .iter()
        .filter_map(|(_, ids)| ids.as_ref())
        .flatten()
        .cloned()
        .collect();
    want.sort();
    want.dedup();
    let chunks: Vec<Vec<String>> = want.chunks(100).map(<[String]>::to_vec).collect();
    let mut records: HashMap<String, HubSpotRecord> = HashMap::new();
    // 1 まとまりの失敗は、その取引が付いた会社だけを「読めなかった」にする (下で、返らなかった取引として扱う)
    let mut reads = futures::stream::iter(
        chunks
            .into_iter()
            .map(|ids| async move { client.batch_read("deals", &ids, OTHER_PROPS).await }),
    )
    .buffer_unordered(READS_AT_ONCE);
    while let Some(r) = reads.next().await {
        match r {
            Ok(rows) => records.extend(rows.into_iter().map(|r| (r.id.clone(), r))),
            Err(e) => tracing::warn!(
                error_kind = e.error_kind(),
                "company notice: deals unavailable"
            ),
        }
    }
    let mut out: HashMap<String, CompanyMarks> = companies
        .iter()
        .filter(|c| !pages.contains_key(*c))
        .map(|c| {
            let failed = CompanyMarks {
                failed: true,
                ..CompanyMarks::default()
            };
            (c.clone(), failed)
        })
        .collect();
    for (company, ids) in plans {
        let page = &pages[&company];
        let mut m = CompanyMarks {
            deals: page.ids.iter().cloned().collect(),
            ..CompanyMarks::default()
        };
        m.cut = page.more || ids.as_ref().is_none_or(|ids| ids.len() < m.deals.len());
        for id in ids.iter().flatten() {
            let Some(d) = records.get(id) else {
                // 読めなかった・応答に返らなかった取引は、印が無いとは言えない
                m.failed = true;
                continue;
            };
            if d.archived {
                continue;
            }
            m.marked.extend(marks_of(d, no_call));
            if is_contracted(d) {
                m.contracted.push(id.clone());
            }
            if is_suspect(d) {
                m.suspect.push(id.clone());
            }
        }
        // 1 回の上限で見なかった会社は控えず、次の要求で読む
        if ids.is_none() {
            m.deals.clear();
        }
        out.insert(company, m);
    }
    out
}

/// 取引 1 件の注意を組み立てる。`companies` が `None` なら会社との関連を読めなかった
fn notice_of(
    deal: &str,
    companies: Option<&[String]>,
    marks: &HashMap<String, Arc<CompanyMarks>>,
    names: bool,
    portal: &str,
) -> CompanyNotice {
    let mut out = CompanyNotice {
        deal_id: deal.to_string(),
        blocked: false,
        read: true,
        notices: Vec::new(),
        deals: Vec::new(),
        deals_total: 0,
    };
    let Some(companies) = companies else {
        out.read = false;
        out.notices.push(UNREAD.into());
        return out;
    };
    if companies.is_empty() {
        out.notices.push(NO_COMPANY.into());
        return out;
    }
    let found: Vec<&CompanyMarks> = companies
        .iter()
        .filter_map(|c| marks.get(c))
        .map(Arc::as_ref)
        .collect();
    let failed = found.len() < companies.len() || found.iter().any(|m| m.failed);
    let mut seen = HashSet::new();
    let others: Vec<&Marked> = found
        .iter()
        .flat_map(|m| &m.marked)
        .filter(|m| m.id != deal && seen.insert(m.id.as_str()))
        .collect();
    let (hard, soft): (Vec<&Marked>, Vec<&Marked>) =
        others.into_iter().partition(|m| !m.hard.is_empty());
    let other = |ids: &[String]| ids.iter().any(|id| id != deal);
    out.blocked = !hard.is_empty();
    if out.blocked {
        out.notices
            .push("同じ会社に架電禁止の取引があります".into());
    } else if !soft.is_empty() {
        let names: BTreeSet<&String> = soft.iter().flat_map(|m| &m.soft).collect();
        let names: String = names.iter().map(|x| format!("「{x}」")).collect();
        out.notices.push(format!(
            "同じ会社の別の取引が{names}です。かける前に確かめる"
        ));
    }
    if !out.blocked && found.iter().any(|m| other(&m.suspect)) {
        out.notices.push(
            "同じ会社に、担当者ブロックの疑いの取引があります。かける前に確かめてください".into(),
        );
    }
    if found.iter().any(|m| other(&m.contracted)) {
        out.notices.push("同じ会社が契約中です".into());
    }
    if failed {
        out.read = false;
        out.notices.push(UNREAD.into());
    } else if found.iter().any(|m| m.cut) {
        out.notices.push(CUT.into());
    }
    let list = if out.blocked { hard } else { soft };
    out.deals_total = list.len() as u32;
    out.deals = list
        .into_iter()
        .take(MAX_MARKS)
        .map(|m| CompanyNoticeDeal {
            name: m.name.clone().filter(|_| names),
            kinds: if out.blocked { &m.hard } else { &m.soft }.clone(),
            url: names.then(|| record_url(portal, RecordType::Deal, &m.id)),
        })
        .collect();
    out
}

/// 番号の候補 (`flow::phone_candidates`) に出す注意。架電一覧の行と同じ決まり・同じ言葉で返す (`items` の順)。
/// `items` は (取引, その取引に付く会社)。控えは使わず、読み直す
pub(crate) async fn notices_of_companies(
    client: &HubSpotClient,
    items: &[(String, Vec<String>)],
    no_call: &[NoCallStage],
) -> Vec<CompanyNotice> {
    let mut ids: Vec<String> = items.iter().flat_map(|(_, c)| c.iter().cloned()).collect();
    ids.sort();
    ids.dedup();
    let mut marks: HashMap<String, Arc<CompanyMarks>> = HashMap::new();
    for chunk in ids.chunks(MAX_LIMIT as usize) {
        let read = read_marks(client, chunk, no_call).await;
        marks.extend(read.into_iter().map(|(c, m)| (c, Arc::new(m))));
    }
    let portal = hubspot_portal_id();
    items
        .iter()
        .map(|(d, c)| notice_of(d, Some(c), &marks, true, &portal))
        .collect()
}

/// 番号が付いている取引 1 件の印 (`flow::phone_candidates`)
pub(crate) struct DealMark {
    /// 架電禁止・ブロック (この番号は候補にしない)
    pub blocked: bool,
    /// 「かけるな」ではない印と、契約中など。候補に添える文
    pub notes: Vec<String>,
}

/// 印を読むのに要る取引の項目
pub(crate) const MARK_PROPS: &[&str] = OTHER_PROPS;

pub(crate) fn deal_mark(d: &HubSpotRecord, no_call: &[NoCallStage]) -> DealMark {
    let m = marks_of(d, no_call);
    let mut notes = Vec::new();
    for x in m.iter().flat_map(|m| &m.soft) {
        notes.push(format!("「{x}」の取引にある番号です。かける前に確かめる"));
    }
    if is_suspect(d) {
        notes.push("担当者ブロックの疑いの取引にある番号です。かける前に確かめてください".into());
    }
    if is_contracted(d) {
        notes.push("契約中の取引にある番号です".into());
    }
    DealMark {
        blocked: m.is_some_and(|m| !m.hard.is_empty()),
        notes,
    }
}

const NO_COMPANY: &str = "会社では確かめられていません（取引に会社が付いていません）";
const UNREAD: &str = "会社では確かめられていません（読み取れませんでした）";
const CUT: &str = "同じ会社の取引が多く、確かめきれていません";

/// 取引ごとの注意 (`deals` の順)
async fn load(
    client: HubSpotClient,
    ctx: Arc<CrmCtx>,
    deals: Vec<String>,
    no_call: Vec<NoCallStage>,
    names: bool,
    fresh: bool,
) -> Vec<CompanyNotice> {
    let cache = &ctx.queue.notices;
    let started = cache.started();
    let mut companies: HashMap<String, Arc<Vec<String>>> = HashMap::new();
    if !fresh {
        for d in &deals {
            if let Some(v) = cache.companies.get(d) {
                companies.insert(d.clone(), v);
            }
        }
    }
    let missing: Vec<String> = deals
        .iter()
        .filter(|d| !companies.contains_key(*d))
        .cloned()
        .collect();
    if !missing.is_empty() {
        match client
            .batch_association_id_pages("deals", "companies", &missing)
            .await
        {
            Ok(pages) => {
                for (d, p) in pages {
                    let v = Arc::new(p.ids);
                    cache.companies.insert(d.clone(), v.clone());
                    companies.insert(d, v);
                }
            }
            Err(e) => tracing::warn!(
                error_kind = e.error_kind(),
                "company notice: companies of deals unavailable"
            ),
        }
    }
    let mut marks: HashMap<String, Arc<CompanyMarks>> = HashMap::new();
    let mut need: Vec<String> = companies.values().flat_map(|v| v.iter().cloned()).collect();
    need.sort();
    need.dedup();
    if !fresh {
        need.retain(|c| match cache.marks.get(c) {
            Some(m) => {
                marks.insert(c.clone(), m);
                false
            }
            None => true,
        });
    }
    if !need.is_empty() {
        for (c, m) in read_marks(&client, &need, &no_call).await {
            let m = Arc::new(m);
            cache.keep(&c, &m, started);
            marks.insert(c, m);
        }
    }
    let portal = hubspot_portal_id();
    deals
        .iter()
        .map(|d| {
            let cs = companies.get(d).map(|v| v.as_slice());
            notice_of(d, cs, &marks, names, &portal)
        })
        .collect()
}

/// `ids=1,2,3` (1〜50 件) と `fresh=1`
fn parse_query(raw: &str) -> Option<(Vec<String>, bool)> {
    let mut ids: Vec<String> = Vec::new();
    let mut fresh = false;
    let url = reqwest::Url::parse(&format!("http://x/?{raw}")).ok()?;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "ids" => ids.extend(v.split(',').map(str::to_string)),
            "fresh" => fresh = v == "1",
            _ => return None,
        }
    }
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    let ok =
        !ids.is_empty() && ids.len() <= MAX_LIMIT as usize && ids.iter().all(|i| is_valid_id(i));
    ok.then_some((ids, fresh))
}

pub(crate) async fn get_company_notices(
    session: Session,
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<CrmCtx>>,
    RawQuery(raw): RawQuery,
) -> Response {
    let principal =
        match rbac::authorize(&session, &state, &ctx.access, Some(RecordType::Deal)).await {
            Ok(p) => p,
            Err(denied) => return denied.into_response(),
        };
    let Some((ids, fresh)) = parse_query(raw.as_deref().unwrap_or("")) else {
        return bad_param("ids");
    };
    let Some(client) = state.crm_hubspot() else {
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "not_configured");
    };
    let names = rbac::resolve_role(&principal).reads_all_records();
    let client = if ids.len() > 1 {
        client.background()
    } else {
        HubSpotClient::clone(&client)
    };
    let settings = FlowState::global().settings(state.audit.as_ref()).await;
    let no_call = FlowState::effective(&settings).no_call_stages;
    // 締め切りが来ても読み取りは続けて控えに入れる (画面はもう一度聞く)
    let job = tokio::spawn(load(client, ctx.clone(), ids, no_call, names, fresh));
    match tokio::time::timeout(CRM_REQUEST_DEADLINE, job).await {
        Ok(Ok(items)) => Json(CompanyNoticesResponse { items }).into_response(),
        Ok(Err(_)) => error_json(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        Err(_) => timeout_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 書き込んだ取引の会社だけを捨てる() {
        let c = NoticeCache::default();
        c.put_for_test("60", &["1"]);
        c.put_for_test("61", &["2"]);
        c.forget_deal("1");
        assert!(!c.has_for_test("60"));
        assert!(c.has_for_test("61"));
    }

    /// 読んでいる間の書き込みで控えないのは、その取引が付いた会社の答えだけ
    #[test]
    fn 読んでいる間にほかの会社を保存しても控える() {
        let marks = |deals: &[&str]| {
            Arc::new(CompanyMarks {
                deals: deals.iter().map(|d| d.to_string()).collect(),
                ..CompanyMarks::default()
            })
        };
        let c = NoticeCache::default();
        c.forget_deal("1"); // 読み始める前の書き込みは関係ない
        let started = c.started();
        c.forget_deal("2");
        c.keep("60", &marks(&["1", "9"]), started);
        c.keep("61", &marks(&["2", "8"]), started);
        assert!(c.has_for_test("60"));
        assert!(!c.has_for_test("61"));
        // 後から読み始めた答えは控える
        c.keep("61", &marks(&["2", "8"]), c.started());
        assert!(c.has_for_test("61"));

        // 覚えきれないほど書き込まれたら、確かめられないので控えない
        for _ in 0..=WRITTEN_MAX {
            c.forget_deal("7");
        }
        c.keep("62", &marks(&["5"]), started);
        assert!(!c.has_for_test("62"));
        c.keep("62", &marks(&["5"]), c.started());
        assert!(c.has_for_test("62"));
    }

    /// 1 回の上限は、取引の少ない会社から使う。入りきらない会社は読まない
    #[test]
    fn 取引の少ない会社から上限まで読む() {
        let page = |from: usize, n: usize| crate::hubspot::client::AssociationPage {
            ids: (from..from + n).map(|i| i.to_string()).collect(),
            more: false,
        };
        let mut pages: HashMap<String, _> = (0..5)
            .map(|i| (format!("big{i}"), page(10_000 * (i + 1), 400)))
            .collect();
        pages.insert("small".into(), page(1, 2));
        let plans: HashMap<_, _> = plan(&pages).into_iter().collect();
        assert_eq!(plans["small"].as_ref().map(Vec::len), Some(2));
        let read: Vec<_> = plans.values().flatten().collect();
        assert_eq!(
            read.iter().map(|v| v.len()).max(),
            Some(MAX_DEALS_PER_COMPANY)
        );
        assert!(read.iter().map(|v| v.len()).sum::<usize>() <= MAX_DEALS_PER_REQUEST);
        assert_eq!(plans.values().filter(|p| p.is_none()).count(), 1);
    }
}
