//! 案件の本文（連絡の本文・電話の文字起こしの全文など）を、その案件の担当と管理者だけに見せるための判定。
//! 案件管理の連絡の一覧と、コンサルKPI の案件の詳細が同じものを使う（2 つ作らない）。
//!
//! - 担当 = 案件管理の「自分の担当」と同じ判定。HubSpot の取引の「コンサル担当」（担当者の番号）が、
//!   本人のメールの担当者の番号と同じ人。名前や担当の履歴では比べない（同じ名字の人・前の担当を通さないため）。
//!   取引の担当者（営業）も含まない。
//! - 管理者 = CRM と同じ判定（`ADMIN_EMAILS` か `accounts.role = admin`）。
//! - 担当の情報をまだ読めていない・古すぎるときは、見せない側に倒す（[`DealAccess::Unknown`]）。
use super::{owner_todo, JobReadService};
use crate::{crm::rbac, AppState};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// 担当の情報がこれより古いときは、担当を決めない（更新の失敗が続くと、前の担当のまま残るため）。
/// ふだんは画面の要求のときに 5 分、開く人がいない間も 30 分おきに読み直している。
const MAX_AGE: Duration = Duration::from_secs(60 * 60);

/// 担当を持つ取引の項目。
const CONSULTANT: &str = "consultant";
const DEAL_OWNER: &str = "hubspot_owner_id";

/// この案件の本文を見られるか。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DealAccess {
    /// 担当コンサルか管理者。
    Full,
    /// それ以外の社内の人。
    Limited,
    /// 担当の情報をまだ読めていない・古すぎる（見せない側に倒す）。
    Unknown,
}

impl DealAccess {
    pub(crate) fn is_full(self) -> bool {
        self == Self::Full
    }
}

/// 担当者の一覧を持つ案件管理の読み取り。本番で 1 つだけ登録し、案件管理の外（コンサルKPI）から使う。
static SERVICE: OnceLock<Arc<JobReadService>> = OnceLock::new();

/// 案件管理の読み取りを登録する（起動時に 1 回）。
pub(super) fn register(service: &Arc<JobReadService>) {
    let _ = SERVICE.set(service.clone());
}

/// 登録した案件管理の読み取り。求人の一覧・担当者・会社名の控えを共有するため、ほかの機能もこれを使う
/// （新しく作ると一覧が空のままで、いつまでも「準備中」になる）。
pub(crate) fn registered() -> Option<Arc<JobReadService>> {
    SERVICE.get().cloned()
}

/// 担当の情報（担当者と取引のコンサル担当）を持つ案件管理の読み取りを渡して判定する。
pub(crate) async fn deal_access_with(
    state: &AppState,
    service: Option<&JobReadService>,
    deal: &str,
    email: &str,
) -> DealAccess {
    let lookup = rbac::lookup_role(state, &rbac::global_role_cache(), email, Instant::now()).await;
    if rbac::finalize_role(lookup, email, &state.config.admin_emails).is_admin() {
        return DealAccess::Full;
    }
    let Some(service) = service else {
        return DealAccess::Unknown;
    };
    let view = owner_todo::view(service).await;
    let snapshot = view.snapshot.as_deref();
    owner_access(snapshot, view.read_at, deal, email, CONSULTANT)
}

/// 取引の担当者（HubSpot の取引の「担当者」。営業）か。担当の決め方は [`deal_access_with`] と同じ。
/// MTG で決まったことの中身は、コンサル担当・管理者のほかに、この人にも見せる（D146）。
pub(super) async fn is_deal_owner(service: &JobReadService, deal: &str, email: &str) -> bool {
    let view = owner_todo::view(service).await;
    let snapshot = view.snapshot.as_deref();
    owner_access(snapshot, view.read_at, deal, email, DEAL_OWNER).is_full()
}

fn owner_access(
    snapshot: Option<&owner_todo::Snapshot>,
    read_at: Option<Instant>,
    deal: &str,
    email: &str,
    field: &str,
) -> DealAccess {
    // 全件を読み終える前の、索引から仮に作った分には、読んだ時刻が無い。
    let fresh = read_at.is_some_and(|at| at.elapsed() < MAX_AGE);
    let Some(snapshot) = snapshot.filter(|s| fresh && s.complete) else {
        return DealAccess::Unknown;
    };
    let query = owner_todo::OwnerQuery::default();
    match snapshot.selection(&query, email).0 {
        // `selection` の None は「全員」の意味（本人の担当者が無い・2 つ以上ある）なので、担当とはみなさない。
        Some(me) if snapshot.matches(deal, field, Some(&me)) => DealAccess::Full,
        _ => DealAccess::Limited,
    }
}

/// 議事の約束の文・発言の引用・電話の要約（「次にやること」を含む）を返してよい取引（D146・D275）。
/// コンサル担当・取引の担当者・管理者だけ。決められないとき（担当の情報をまだ読めていない・古い）は、どの取引も返さない。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromiseScope {
    /// 管理者。全部の取引。
    All,
    /// この取引だけ（空なら、どの取引も返さない）。
    Deals(std::collections::BTreeSet<String>),
}

impl Default for PromiseScope {
    fn default() -> Self {
        Self::Deals(Default::default())
    }
}

impl PromiseScope {
    pub(crate) fn allows(&self, deal: &str) -> bool {
        match self {
            Self::All => true,
            Self::Deals(deals) => !deal.trim().is_empty() && deals.contains(deal.trim()),
        }
    }
}

/// 取引ごとの判定は、「今日の MTG」（D146、`mtg_reminder::gate`）と同じ [`owner_access`] を、
/// コンサル担当と取引の担当者の 2 つの項目に当てたもの。
fn promise_deals(
    snapshot: Option<&owner_todo::Snapshot>,
    read_at: Option<Instant>,
    email: &str,
) -> PromiseScope {
    let Some(s) = snapshot else {
        return PromiseScope::default();
    };
    PromiseScope::Deals(
        s.deals
            .keys()
            .filter(|deal| {
                [CONSULTANT, DEAL_OWNER]
                    .iter()
                    .any(|field| owner_access(snapshot, read_at, deal, email, field).is_full())
            })
            .cloned()
            .collect(),
    )
}

/// 見ている人に、議事の約束などを返してよい取引の集まり。メールが空なら、どの取引も返さない。
pub(crate) async fn promise_scope(state: &AppState, email: &str) -> PromiseScope {
    promise_scope_with(state, SERVICE.get().map(Arc::as_ref), email).await
}

/// [`promise_scope`] の中身（担当の情報を持つ案件管理の読み取りを渡す）。
pub(crate) async fn promise_scope_with(
    state: &AppState,
    service: Option<&JobReadService>,
    email: &str,
) -> PromiseScope {
    if email.trim().is_empty() {
        return PromiseScope::default();
    }
    let lookup = rbac::lookup_role(state, &rbac::global_role_cache(), email, Instant::now()).await;
    if rbac::finalize_role(lookup, email, &state.config.admin_emails).is_admin() {
        return PromiseScope::All;
    }
    let Some(service) = service else {
        return PromiseScope::default();
    };
    let view = owner_todo::view(service).await;
    promise_deals(view.snapshot.as_deref(), view.read_at, email)
}

/// 登録した案件管理の読み取りで判定する（案件管理の外から呼ぶとき）。
pub(crate) async fn deal_access(state: &AppState, deal: &str, email: &str) -> DealAccess {
    deal_access_with(state, SERVICE.get().map(Arc::as_ref), deal, email).await
}

/// 続いている契約のどれかのコンサル担当か。手元の控えだけを見て、読み直しは始めない。
/// 担当の情報をまだ読めていない・古すぎるときは None。
pub(crate) async fn is_consultant(email: &str) -> Option<bool> {
    let (read_at, snapshot) = owner_todo::held(SERVICE.get()?).await?;
    consults(&snapshot, read_at, email)
}

fn consults(snapshot: &owner_todo::Snapshot, read_at: Instant, email: &str) -> Option<bool> {
    if !snapshot.complete || read_at.elapsed() >= MAX_AGE {
        return None;
    }
    Some(snapshot.deals.values().any(|d| {
        let ended = d
            .record
            .value("dealstage")
            .is_some_and(|s| owner_todo::ENDED_STAGES.contains(&s));
        !ended
            && d.assignment.consultant.as_deref().is_some_and(|id| {
                snapshot
                    .owners
                    .iter()
                    .any(|o| o.id == id && o.is_email(email))
            })
    }))
}

#[cfg(test)]
#[path = "deal_access_tests.rs"]
mod tests;
