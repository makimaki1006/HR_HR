//! 下書きを作って覚える所。画面で開いたとき ([`Drafts::get`]) と、周回 ([`Drafts::prebuild`]) が同じものを使う。
//!
//! - 「やること」1 件につき 1 つだけ覚え、利用者のあいだで共有する (見せる範囲は `access` が応答のたびに分ける)
//! - 作った直後に形を確かめる ([`check`])。外れた部品はエラーにし、書く・送る所を出さない
//! - 単一インスタンス前提 (覚えているのはプロセス内だけ)

use futures::FutureExt;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};

use super::settings::{self, SettingSpec, DRAFT_CACHE_MINUTES};
use super::*;
use crate::flow::actions::{self, FlowActionState};
use crate::flow::detect::jst;
use crate::flow::worker::FlowState;
use crate::flow::{records, FlowObjectType};

/// 部品 1 つが下書きを作るのを待つ最長 (仮)
pub(super) const BUILD_LIMIT: Duration = Duration::from_secs(40);
/// 読めなかった記録がある・裏で作っている途中のときに覚える時間 (仮)
const ERROR_TTL: Duration = Duration::from_secs(60);
/// 作れなかった・待ちきれなかった下書きを覚える時間 (仮)。次に開いたときは作り直し、続けて重なった要求だけをまとめる
const RETRY_TTL: Duration = Duration::from_secs(5);
/// 保存された設定を覚える時間
const SETTINGS_TTL: Duration = Duration::from_secs(60);
/// 覚える「やること」の数 (周回で作った分は数えない)
const CACHE_MAX: usize = 500;
/// 1 周で先に作るのに使う最長の時間 (仮)
const PREBUILD_LIMIT: Duration = Duration::from_secs(300);

/// 1 周で先に作るときの HubSpot の読み取りの上限 (回)
pub static PREBUILD_CALLS: SettingSpec = SettingSpec {
    key: "prebuild_calls_per_cycle",
    label: "周回で下書きを先に作るときの HubSpot の読み取りの上限（1 周あたりの回数）",
    default: || json!(60),
    check: |v| match v.as_u64() {
        Some(0..=500) => Ok(()),
        _ => Err("0〜500 の整数にしてください".into()),
    },
};

/// 画面で開いたときに使い回す時間。作れなかった・待ちきれなかった (`retry`) なら次に開いたときに作り直し、
/// 読めなかった・裏で作っている途中 (`short`) なら短くする
fn view_ttl(retry: bool, short: bool, normal: Duration) -> Duration {
    if retry {
        RETRY_TTL.min(normal)
    } else if short {
        ERROR_TTL.min(normal)
    } else {
        normal
    }
}

/// 覚えている下書き 1 件
#[derive(Clone)]
pub(super) struct Entry {
    at: Instant,
    /// 画面で開いたときに使い回す時間
    ttl: Duration,
    /// 押してよい時間 (過ぎたら作り直してから押してもらう)
    act_ttl: Duration,
    /// 作ったときの担当 (替わったら使い回さない)
    assignee: Option<String>,
    pub body: FlowDraftResponse,
}

impl Entry {
    fn fresh(&self) -> bool {
        self.at.elapsed() < self.ttl
    }
    /// 押してよい古さか
    pub fn pressable(&self) -> bool {
        self.at.elapsed() < self.act_ttl
    }
}

pub(super) type Slot = Arc<tokio::sync::Mutex<Option<Entry>>>;

/// 覚えている下書きと設定 (プロセスに 1 つ)
#[derive(Default)]
pub struct Drafts {
    /// 「やること」ごとに 1 つ。鍵を持ったまま作るので、同時に開いても 1 回しか作らない
    cache: Mutex<HashMap<String, Slot>>,
    /// 周回で作った「やること」(数が多くても捨てない。一覧から消えたら外す)
    pre: Mutex<BTreeSet<String>>,
    settings: tokio::sync::Mutex<Option<(Instant, Arc<BTreeMap<String, Value>>)>>,
}

/// 周回で先に作った結果 (ログ用)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrebuildStats {
    pub built: usize,
    /// 上限か時間切れで次の周回に回した数
    pub carried: usize,
    /// HubSpot の読み取りの回数
    pub calls: u32,
}

/// 周回か画面で最後に作った下書き (古くても返す。`built_at` で見分ける)。
/// 朝の知らせなど、サーバーの中から数を読む所が使う。**見せる範囲で分けていない**ので、画面にそのまま返さない
pub async fn latest(task_key: &str) -> Option<FlowDraftResponse> {
    Drafts::global().latest(task_key).await
}

impl Drafts {
    pub fn global() -> Arc<Drafts> {
        static G: OnceLock<Arc<Drafts>> = OnceLock::new();
        G.get_or_init(Arc::default).clone()
    }

    pub async fn latest(&self, task_key: &str) -> Option<FlowDraftResponse> {
        let slot = self.existing(task_key)?;
        let g = slot.lock().await;
        g.as_ref().map(|e| e.body.clone())
    }

    pub(super) fn slot(&self, key: &str) -> Slot {
        let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if !g.contains_key(key) {
            let pre = self.pre.lock().unwrap_or_else(|e| e.into_inner());
            // 期限の切れたものを捨てる (ファイルの中身も持つので、残し続けない)。作っている途中のものは残す
            let full = g.len() >= CACHE_MAX + pre.len();
            g.retain(|k, v| {
                pre.contains(k)
                    || Arc::strong_count(v) > 1
                    || (!full
                        && v.try_lock()
                            .is_ok_and(|e| e.as_ref().is_some_and(|e| e.fresh() || e.pressable())))
            });
        }
        g.entry(key.to_string()).or_default().clone()
    }

    fn existing(&self, key: &str) -> Option<Slot> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    /// 試験用: 作ってから時間がたったことにする
    #[cfg(test)]
    pub(crate) async fn age_for_test(&self, key: &str, by: Duration) {
        if let Some(e) = self.slot(key).lock().await.as_mut() {
            e.at -= by;
        }
    }

    /// 覚えている下書きを捨てる (次に開いたときに作り直す)
    pub(super) async fn forget(&self, keys: impl IntoIterator<Item = &String>) {
        let slots: Vec<Slot> = keys.into_iter().filter_map(|k| self.existing(k)).collect();
        for s in slots {
            *s.lock().await = None;
        }
    }

    /// 設定が変わった (設定も下書きも読み直す)
    pub(super) async fn settings_changed(&self) {
        *self.settings.lock().await = None;
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// 管理者が保存した設定 (60 秒覚える)。読めなければ前の値、それも無ければ既定
    pub(super) async fn stored(&self, audit: Option<&AuditDb>) -> Arc<BTreeMap<String, Value>> {
        let mut g = self.settings.lock().await;
        if let Some((_, v)) = g.as_ref().filter(|(at, _)| at.elapsed() < SETTINGS_TTL) {
            return v.clone();
        }
        let loaded = match audit {
            Some(a) => settings::load(a).await.ok(),
            None => None,
        };
        match loaded {
            Some(v) => {
                let v = Arc::new(v);
                *g = Some((Instant::now(), v.clone()));
                v
            }
            None => g.as_ref().map(|(_, v)| v.clone()).unwrap_or_default(),
        }
    }

    pub(super) async fn draft_ctx(
        &self,
        state: &Arc<AppState>,
        task: &FlowTask,
        hubspot: Option<Arc<HubSpotClient>>,
    ) -> DraftCtx {
        let audit = state.audit.clone();
        let now = Utc::now();
        let (mut done, mut own, mut unread) = (vec![], vec![], audit.is_none());
        if let Some(a) = &audit {
            match actions::load(a, &task.key, now).await {
                Ok(v) => done = v,
                Err(_) => {
                    unread = true;
                    tracing::warn!("flow: 押した動きの記録を読めませんでした");
                }
            }
            if is_deal(task) {
                match records::of_deal(a, &task.object_id).await {
                    // 前の契約で入れた記録は、無いものとして下書きを作る (D171)
                    Ok(v) => {
                        own = (v.into_iter())
                            .filter(|r| !FlowState::global().is_previous_contract(r))
                            .collect()
                    }
                    Err(_) => {
                        unread = true;
                        tracing::warn!("flow: HR_HR 側の記録を読めませんでした");
                    }
                }
            }
        }
        // 計上のキャンセルの取引には、キャンセルの相談で入った承認を写す (入れ直させない。D286)
        if !own.iter().any(|r| r.kind == records::CANCEL_APPROVAL) {
            own.extend(FlowState::global().cancel_approval_of(&task.object_id));
        }
        DraftCtx {
            state: state.clone(),
            hubspot,
            stored_settings: self.stored(audit.as_ref()).await,
            audit,
            now: now.with_timezone(&jst()),
            actions: done,
            records: own,
            unread,
            folded_from: FlowState::global().folded_from(&task.key),
            sent_urls: Arc::default(),
            fresh: false,
        }
    }

    /// 覚えている下書き。無い・期限が切れた・`fresh` なら作る
    pub(super) async fn get(
        &self,
        state: &Arc<AppState>,
        task: &FlowTask,
        fresh: bool,
    ) -> FlowDraftResponse {
        let slot = self.slot(&task.key);
        let mut entry = slot.lock().await;
        if let Some(e) = entry
            .as_ref()
            .filter(|e| !fresh && e.fresh() && e.assignee == task.assignee_email)
        {
            return e.body.clone();
        }
        let e = self.build(state, task, state.crm_hubspot(), fresh).await;
        let body = e.body.clone();
        *entry = Some(e);
        body
    }

    async fn build(
        &self,
        state: &Arc<AppState>,
        task: &FlowTask,
        hubspot: Option<Arc<HubSpotClient>>,
        fresh: bool,
    ) -> Entry {
        let mut dc = self.draft_ctx(state, task, hubspot).await;
        dc.fresh = fresh;
        let built_at = dc.now.to_rfc3339_opts(SecondsFormat::Millis, false);
        // この行にまとまっている行の部品も並べる (D215。商談の前日の確認は、部品が自分で受け取り・案内の分も作る)。
        // 部品には、消えた行の番号と始まりを付けた「やること」を渡す
        let mut parts: Vec<(FlowTask, &'static dyn Drafter)> = (for_junction(&task.junction))
            .map(|d| (task.clone(), d))
            .collect();
        {
            use crate::flow::worker::{HAND_OVER, INVITE_PARTNER};
            let own = task.junction == INVITE_PARTNER;
            let folded = FlowState::global().folded_rows(&task.key);
            for f in folded.iter().filter(|f| !own || f.rule == HAND_OVER) {
                for d in for_junction(&f.rule) {
                    if parts.iter().all(|(_, x)| x.id() != d.id()) {
                        let mut t = task.clone();
                        t.junction = f.rule.clone();
                        t.started_at = f.started_at.clone();
                        parts.push((t, d));
                    }
                }
            }
        }
        let mut groups = futures::future::join_all(parts.iter().map(|(task, d)| {
            let (dc, built_at) = (&dc, &built_at);
            async move {
                let mut g = FlowDraftGroup {
                    drafter: d.id().into(),
                    label: d.label().into(),
                    actions: dc
                        .actions
                        .iter()
                        .filter(|a| a.drafter == d.id())
                        .cloned()
                        .collect(),
                    ..Default::default()
                };
                // 部品が落ちても (panic)、ほかの部品と、周回 (見張り役の全体) を止めない
                let made = std::panic::AssertUnwindSafe(async { d.build(task, dc).await })
                    .catch_unwind();
                let made = tokio::time::timeout(BUILD_LIMIT, made).await.map(|r| {
                    r.unwrap_or_else(|_| {
                        tracing::error!(drafter = d.id(), "flow: 下書きを作る途中で落ちました");
                        Err(DraftError(
                            "下書きを作る途中で止まりました。続くときは管理者に知らせてください".into(),
                        ))
                    })
                });
                match made {
                    Ok(Ok(mut drafts)) => match check(task, &drafts) {
                        Ok(()) => {
                            for x in &mut drafts {
                                x.built_at = built_at.clone();
                                old_meetings(x, &g.actions);
                            }
                            g.drafts = drafts;
                        }
                        Err(m) => {
                            tracing::error!(drafter = d.id(), "flow: 下書きの形の誤り: {m}");
                            g.error = Some(format!(
                                "下書きの作り方に誤りがあるため、出していません（{m}）。管理者に知らせてください"
                            ));
                        }
                    },
                    Ok(Err(DraftError(m))) => g.error = Some(m),
                    Err(_) => {
                        g.error = Some(
                            "時間内に作れませんでした。少し待ってから作り直してください".into(),
                        )
                    }
                }
                g
            }
        }))
        .await;
        limit_files(&mut groups);
        let normal =
            Duration::from_secs(60 * dc.setting(&DRAFT_CACHE_MINUTES).as_u64().unwrap_or(30));
        let retry = (groups.iter()).any(|g| g.error.is_some() || g.drafts.iter().any(|d| d.retry));
        // 裏で AI の答えを待っている下書きは長く覚えない (答えが出た後も、前の「作っています」を出し続けないため)
        let pending = groups.iter().any(|g| g.drafts.iter().any(|d| d.pending));
        let problems = if dc.unread {
            vec!["HR_HR 側の記録（予定日・前に押した結果など）を読めませんでした。「入っていない」とは限りません。1 分ほど待ってから作り直してください".to_string()]
        } else {
            vec![]
        };
        Entry {
            at: Instant::now(),
            ttl: view_ttl(retry, pending || dc.unread, normal),
            act_ttl: if dc.unread {
                ERROR_TTL.min(normal)
            } else {
                normal
            },
            assignee: task.assignee_email.clone(),
            body: FlowDraftResponse {
                key: task.key.clone(),
                built_at,
                groups,
                records: dc.records,
                problems,
                viewer_is_owner: true,
                viewer_can_settle: false,
            },
        }
    }

    /// 周回の後に、[`Drafter::prebuild`] の部品がある「やること」の下書きを作っておく (作ってから時間がたったものだけ)。
    /// HubSpot の読み取りが上限に達したら止め、残りは次の周回で作る (まだ作っていないもの・古いものから)
    pub async fn prebuild(&self, state: &Arc<AppState>, flow: &FlowState) -> PrebuildStats {
        let tasks: Vec<FlowTask> = flow
            .snapshot()
            .tasks
            .into_iter()
            .filter(|t| for_junction(&t.junction).any(|d| d.prebuild()) && !flow.is_hidden(t))
            .collect();
        {
            // 一覧から消えた「やること」の分は捨てる
            let now: BTreeSet<String> = tasks.iter().map(|t| t.key.clone()).collect();
            let mut pre = self.pre.lock().unwrap_or_else(|e| e.into_inner());
            let gone: Vec<String> = pre.difference(&now).cloned().collect();
            *pre = now;
            drop(pre);
            let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            for k in gone {
                c.remove(&k);
            }
        }
        let mut stats = PrebuildStats::default();
        let Some(client) = state.crm_hubspot().filter(|_| !tasks.is_empty()) else {
            return stats;
        };
        let stored = self.stored(state.audit.as_ref()).await;
        let limit = settings::effective(&PREBUILD_CALLS, stored.get(PREBUILD_CALLS.key))
            .as_u64()
            .unwrap_or(0) as u32;
        // 作っていないもの → 古いもの の順
        let mut due: Vec<(Option<Instant>, FlowTask)> = Vec::new();
        for t in tasks {
            let at = match self.existing(&t.key) {
                Some(s) => match s.lock().await.as_ref() {
                    Some(e) if e.fresh() && e.assignee == t.assignee_email => continue,
                    Some(e) => Some(e.at),
                    None => None,
                },
                None => None,
            };
            due.push((at, t));
        }
        due.sort_by_key(|(at, _)| *at);
        let started = Instant::now();
        let mut left = limit;
        for (i, (_, t)) in due.iter().enumerate() {
            if left == 0 || started.elapsed() > PREBUILD_LIMIT {
                stats.carried = due.len() - i;
                break;
            }
            let budget = client.background().with_budget(left);
            let slot = self.slot(&t.key);
            let mut entry = slot.lock().await;
            let e = self
                .build(state, t, Some(Arc::new(budget.clone())), false)
                .await;
            let used = budget.budget_used().min(left);
            stats.calls += used;
            if budget.budget_exceeded() && left < limit {
                // 途中で上限に当たった。前の結果を残し、次の周回で最初から作る
                stats.carried = due.len() - i;
                break;
            }
            // 上限の全部を使っても作れない 1 件は、エラーのまま覚える (毎周、ほかの分を止めないため)
            left -= used;
            stats.built += 1;
            *entry = Some(e);
        }
        stats
    }
}

pub(super) fn is_deal(task: &FlowTask) -> bool {
    task.object_type == FlowObjectType::Deal && !task.object_id.is_empty()
}

/// 部品が作った下書きの形。外れたら、その部品の全部を出さない
pub(crate) fn check(task: &FlowTask, drafts: &[FlowDraft]) -> Result<(), &'static str> {
    let mut ids = BTreeSet::new();
    for d in drafts {
        if d.id.trim().is_empty() || d.id.contains('|') || !ids.insert(d.id.as_str()) {
            return Err("下書きの名前が空か、重なっています");
        }
        if !d.would_write.is_empty() && !d.would_send.is_empty() {
            return Err("書くものと送るものが 1 つの下書きに入っています");
        }
        for w in d.would_write.iter().filter(|w| w.object == "deals") {
            if !is_deal(task) {
                return Err("取引が 1 件に決まらないやることに、取引への書き込みがあります");
            }
            if w.id != task.object_id {
                return Err("このやることの取引でない取引への書き込みがあります");
            }
        }
        if d.would_send.iter().any(|s| s.channel == FlowChannel::Zoom)
            && split_meeting_id(&d.id).is_none()
        {
            return Err("会議の下書きの名前に日時が入っていません");
        }
        let mut names = BTreeSet::new();
        if d.files.iter().any(|f| !names.insert(f.name.as_str())) {
            return Err("ファイルの名前が重なっています");
        }
    }
    Ok(())
}

/// 前の日時で作った会議が残っていれば知らせる (消さない)
fn old_meetings(d: &mut FlowDraft, actions: &[actions::FlowActionStatus]) {
    let Some((base, at)) = split_meeting_id(&d.id) else {
        return;
    };
    for a in actions {
        let Some((b, old)) = split_meeting_id(&a.draft_id) else {
            continue;
        };
        if b != base || old == at {
            continue;
        }
        let when = old.format("%Y-%m-%d %H:%M");
        match a.state {
            FlowActionState::Done => d.warnings.push(format!(
                "前の会議が残っています（{when}）。要らなければ Zoom で消してください"
            )),
            FlowActionState::Unknown | FlowActionState::Reserved => d.warnings.push(format!(
                "前の会議（{when}）ができているかもしれません。Zoom で確かめてください"
            )),
            FlowActionState::Failed => {}
        }
    }
}

/// ファイルの合計が上限を超えたら、超えた部品をエラーにする
fn limit_files(groups: &mut [FlowDraftGroup]) {
    let mut total = 0usize;
    for g in groups {
        let size: usize = g
            .drafts
            .iter()
            .flat_map(|d| &d.files)
            .map(|f| f.content().len())
            .sum();
        if total + size > FILES_MAX_BYTES {
            g.drafts.clear();
            g.error = Some("ファイルの合計が大きすぎるため（上限 5MB）、出していません".into());
        } else {
            total += size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_waiting_for_the_ai_are_kept_only_briefly() {
        // AI の答えを待っている下書きを 30 分覚えると、答えが出ても「間に合いませんでした」のまま
        let normal = Duration::from_secs(30 * 60);
        assert_eq!(view_ttl(false, true, normal), ERROR_TTL);
        assert_eq!(view_ttl(false, false, normal), normal);
        // 作れなかった・待ちきれなかった下書きは、次に開いたときに作り直す
        for short in [true, false] {
            assert_eq!(view_ttl(true, short, normal), RETRY_TTL);
        }
        assert_eq!(
            view_ttl(false, true, Duration::from_secs(10)),
            Duration::from_secs(10)
        );
    }
}
