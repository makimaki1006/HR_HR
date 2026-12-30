//! 背景の周回と、今の「やること」の一覧 (プロセス内だけ。保存しない)。
//!
//! - `FLOW_ENABLED=1` のときだけ動く。無ければ HubSpot を 1 回も読まない
//! - 周回ごとに: 設定を読む (監査 Turso の `flow_settings`、60 秒覚える) → パイプライン定義 (6 時間おき) と
//!   担当者の一覧 (30 分おき) → 決まりごとに読み直す (間隔は `refresh_minutes`、無ければ周回ごと) → 判定
//! - 決まり 1 つの読み取りに失敗しても、ほかの決まりは止めない。失敗した決まりは前の記録のまま判定し、
//!   `stale` と `problems` に出す (やることが全部消えたように見せない)
//! - 範囲より前の件数は 6 時間おきに Search の total だけで数え、`problems` に出す
//! - 単一インスタンス前提 (一覧・「済み」の印の写しはプロセス内)

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset};
use tokio::sync::Mutex;

use super::detect::{detect, jst, sort_tasks, BusinessCalendar, DetectCtx, FlowRecord, OwnerInfo};
use super::read::{self, ReadStats};
use super::records::{self, FlowRecordValue};
use super::rules::{resolve, FlowConfig, Pipelines, ResolvedRule, RuleKind};
use super::{FlowTask, FlowTasksResponse};
use crate::audit::AuditDb;
use crate::hubspot::HubSpotClient;

/// パイプライン定義を読み直す間隔
const PIPELINES_TTL: Duration = Duration::from_secs(6 * 3600);
/// 担当者の一覧を読み直す間隔 (仮)
const OWNERS_TTL: Duration = Duration::from_secs(30 * 60);
/// 範囲より前の件数を数え直す間隔
const RANGE_TTL: Duration = Duration::from_secs(6 * 3600);
/// 範囲より前の件数を 1 周に数える決まりの数 (1 周の呼び出しの山を下げるため分ける。仮)
pub const RANGE_PER_CYCLE: usize = 6;
/// 設定を覚える時間
const SETTINGS_TTL: Duration = Duration::from_secs(60);
/// 「済み」の印を残す日数 (これより古い印は監査の掃除で消える)
pub const MARK_KEEP_DAYS: i64 = 180;
/// 起動してから最初の周回まで
const FIRST_DELAY: Duration = Duration::from_secs(90);
/// 取引の担当が、これより前に読んだものなら担当とみなさない (前の担当に見せ続けないため。仮)
const OWNER_MAX_AGE: Duration = Duration::from_secs(90 * 60);
/// 設定のキー
pub const SETTINGS_KEY: &str = "config";

/// `FLOW_ENABLED` が `1` / `true` / `on` / `yes` か
/// `now` から見た経過時間 (時計が戻ったときは 0)。周回の時刻を引数で受けるので、試験でも同じに動く
fn age(now: DateTime<FixedOffset>, at: DateTime<FixedOffset>) -> Duration {
    (now - at).to_std().unwrap_or_default()
}

pub fn enabled_from(v: Option<&str>) -> bool {
    v.map(|v| v.trim().to_ascii_lowercase())
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "on" | "yes"))
}

/// 担当が決まらないときの出し先。環境変数 `FLOW_FALLBACK_EMAIL` があれば設定より先に使う
fn fallback_email(cfg: &FlowConfig) -> String {
    std::env::var("FLOW_FALLBACK_EMAIL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.fallback_email.trim().to_string())
}

/// 保存された設定 (監査 Turso の `flow_settings`)
#[derive(Debug, Clone, Default)]
pub struct StoredSettings {
    pub config: Option<FlowConfig>,
    /// 保存された値が読めなかった (既定を使っている)
    pub unreadable: bool,
    pub updated_by: String,
    pub updated_at: String,
}

/// 決まり 1 つの最後に読めた記録
#[derive(Debug, Clone)]
struct RuleRecords {
    at: DateTime<FixedOffset>,
    records: Arc<Vec<FlowRecord>>,
    truncated: bool,
    problems: Vec<String>,
}

type Owners = Arc<HashMap<String, OwnerInfo>>;

#[derive(Default)]
struct Inner {
    pipelines: Option<(DateTime<FixedOffset>, Pipelines)>,
    owners: Option<(DateTime<FixedOffset>, Owners)>,
    records: HashMap<String, RuleRecords>,
    /// 範囲より前の件数 (決まりID → (件数, 数えた時刻))
    range: HashMap<String, (u64, DateTime<FixedOffset>)>,
    /// 最後に読めた HR_HR 側の記録
    own_records: Option<Vec<FlowRecordValue>>,
    /// 求人ごとの記録が、対象の求人の全部にそろっている取引 (最後に読めたもの)
    complete_listings: HashSet<String>,
    /// 決まりの表が変わった (次の周回は全部読み直す)
    dirty: bool,
}

/// 今の一覧 (応答に使う)
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub as_of: Option<DateTime<FixedOffset>>,
    /// この周回で読めなかったもの (前の結果を出している)
    pub failed: bool,
    pub problems: Vec<String>,
    pub tasks: Vec<FlowTask>,
    pub cadence_minutes: u32,
    /// 周回 1 回の HubSpot の呼び出し
    pub stats: ReadStats,
    /// owner ID → メール (担当者で絞る用)
    pub owner_emails: HashMap<String, String>,
    /// 「やること」の key → 取引の担当 (`hubspot_owner_id`) のメール (下書きを見せてよい人を決める用)
    pub deal_owners: HashMap<String, String>,
    /// 一覧を作った時刻
    pub made_at: Option<Instant>,
}

/// 見張り役の状態 (プロセスに 1 つ)
pub struct FlowState {
    pub enabled: bool,
    inner: Mutex<Inner>,
    snapshot: std::sync::RwLock<Snapshot>,
    done: std::sync::RwLock<HashSet<String>>,
    settings: std::sync::Mutex<Option<(Instant, StoredSettings)>>,
    /// 周回が 2 つ同時に走らない
    cycle: Mutex<()>,
}

impl FlowState {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            inner: Mutex::new(Inner::default()),
            snapshot: std::sync::RwLock::new(Snapshot::default()),
            done: std::sync::RwLock::new(HashSet::new()),
            settings: std::sync::Mutex::new(None),
            cycle: Mutex::new(()),
        }
    }

    /// プロセスに 1 つの状態 (`FLOW_ENABLED` は最初に読んだ値)
    pub fn global() -> Arc<FlowState> {
        static G: OnceLock<Arc<FlowState>> = OnceLock::new();
        G.get_or_init(|| {
            Arc::new(FlowState::new(enabled_from(
                std::env::var("FLOW_ENABLED").ok().as_deref(),
            )))
        })
        .clone()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.read().map(|s| s.clone()).unwrap_or_default()
    }

    /// 試験用: 今の一覧を差し込む
    #[cfg(test)]
    pub(crate) fn set_tasks_for_test(&self, tasks: Vec<FlowTask>) {
        let mut s = self.snapshot.write().unwrap();
        s.tasks = tasks;
        s.made_at = Some(Instant::now());
    }

    /// 試験用: 取引の担当を差し込む
    #[cfg(test)]
    pub(crate) fn set_deal_owner_for_test(&self, key: &str, email: &str) {
        self.snapshot
            .write()
            .unwrap()
            .deal_owners
            .insert(key.into(), email.into());
    }

    /// 「やること」の取引の担当のメール。周回が止まって古くなったら None (見せない側)
    pub fn deal_owner_email(&self, key: &str) -> Option<String> {
        let s = self.snapshot.read().ok()?;
        s.made_at.filter(|t| t.elapsed() < OWNER_MAX_AGE)?;
        s.deal_owners.get(key).cloned()
    }

    pub fn is_done(&self, key: &str) -> bool {
        self.done.read().is_ok_and(|d| d.contains(key))
    }

    pub fn mark_done_local(&self, key: &str) {
        if let Ok(mut d) = self.done.write() {
            d.insert(key.to_string());
        }
    }

    fn done_set(&self) -> HashSet<String> {
        self.done.read().map(|d| d.clone()).unwrap_or_default()
    }

    /// 保存した設定を覚え直す (管理者の保存の後)
    pub async fn set_settings(&self, s: StoredSettings) {
        if let Ok(mut g) = self.settings.lock() {
            *g = Some((Instant::now(), s));
        }
        self.inner.lock().await.dirty = true;
    }

    /// 設定を読む (60 秒覚える)。監査 DB が無ければ既定
    pub async fn settings(&self, audit: Option<&AuditDb>) -> StoredSettings {
        if let Ok(g) = self.settings.lock() {
            if let Some((at, s)) = g.as_ref() {
                if at.elapsed() < SETTINGS_TTL {
                    return s.clone();
                }
            }
        }
        let Some(audit) = audit.cloned() else {
            return StoredSettings::default();
        };
        let loaded = tokio::task::spawn_blocking(move || load_settings(&audit))
            .await
            .ok()
            .flatten();
        let Some(s) = loaded else {
            // 読めなかったら前の値 (無ければ既定) を使い、覚えない (次の周回で読み直す)
            return self
                .settings
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|(_, s)| s.clone()))
                .unwrap_or_default();
        };
        if let Ok(mut g) = self.settings.lock() {
            *g = Some((Instant::now(), s.clone()));
        }
        s
    }

    /// 今使っている決まりの表 (保存された値が無い・読めなければ既定)
    pub fn effective(s: &StoredSettings) -> FlowConfig {
        s.config.clone().unwrap_or_else(FlowConfig::default_rules)
    }

    /// 今のパイプライン定義 (保存の前の検査に使う)
    pub async fn pipelines(&self) -> Option<Pipelines> {
        self.inner
            .lock()
            .await
            .pipelines
            .as_ref()
            .map(|(_, p)| p.clone())
    }

    /// 「済み」の印を監査 DB から読み直す (起動時に 1 回)
    pub async fn load_marks(&self, audit: &AuditDb) {
        let audit = audit.clone();
        let since = (chrono::Utc::now() - chrono::Duration::days(MARK_KEEP_DAYS)).to_rfc3339();
        let keys = tokio::task::spawn_blocking(move || {
            audit
                .turso()
                .query(
                    "SELECT key FROM flow_task_marks WHERE marked_at >= ?1",
                    &[&since],
                )
                .map(|rows| {
                    rows.into_iter()
                        .filter_map(|r| r.get("key").and_then(|v| v.as_str()).map(String::from))
                        .collect::<Vec<_>>()
                })
        })
        .await;
        match keys {
            Ok(Ok(keys)) => {
                if let Ok(mut d) = self.done.write() {
                    d.extend(keys);
                }
            }
            _ => tracing::warn!("flow: 「済み」の印を読めませんでした (次の起動で読み直します)"),
        }
    }

    /// 周回 1 回 (試験からも呼ぶ)
    pub async fn run_cycle(
        &self,
        client: &HubSpotClient,
        audit: Option<&AuditDb>,
        now: DateTime<FixedOffset>,
        portal_id: &str,
    ) -> ReadStats {
        let _guard = self.cycle.lock().await;
        let mut stats = ReadStats::default();
        let mut problems: Vec<String> = Vec::new();
        let mut failed = false;
        let settings = self.settings(audit).await;
        if settings.unreadable {
            problems
                .push("保存された決まりの表が読めないので、既定の決まりを使っています".to_string());
        }
        let cfg = Self::effective(&settings);
        let (hd, hy) = cfg.holiday_set();
        let cal = BusinessCalendar::new(hd, hy);
        let today = now.with_timezone(&jst()).date_naive();
        let mut inner = self.inner.lock().await;

        // パイプライン定義 (6 時間おき)
        if inner
            .pipelines
            .as_ref()
            .is_none_or(|(at, _)| age(now, *at) >= PIPELINES_TTL)
        {
            match read::read_pipelines(client, &mut stats).await {
                Ok(p) => inner.pipelines = Some((now, p)),
                Err(e) => {
                    failed = true;
                    tracing::warn!(
                        error_kind = e.error_kind(),
                        "flow: パイプライン定義を読めませんでした"
                    );
                    if inner.pipelines.is_none() {
                        problems.push(
                            "HubSpot のパイプライン定義を読めないため、ステージの決まりを判定できません"
                                .to_string(),
                        );
                    }
                }
            }
        }
        // 担当者 (30 分おき)
        if inner
            .owners
            .as_ref()
            .is_none_or(|(at, _)| age(now, *at) >= OWNERS_TTL)
        {
            match read::read_owners(client, &mut stats).await {
                Ok(o) => inner.owners = Some((now, Arc::new(o))),
                Err(e) => {
                    failed = true;
                    tracing::warn!(
                        error_kind = e.error_kind(),
                        "flow: 担当者の一覧を読めませんでした"
                    );
                    if inner.owners.is_none() {
                        problems.push(
                            "HubSpot の担当者の一覧を読めないため、担当を決められない行があります"
                                .to_string(),
                        );
                    }
                }
            }
        }
        let pipelines = inner.pipelines.as_ref().map(|(_, p)| p.clone());
        let owners = inner
            .owners
            .as_ref()
            .map(|(_, o)| o.clone())
            .unwrap_or_default();
        let (rules, resolve_problems): (Vec<ResolvedRule>, Vec<String>) = match &pipelines {
            Some(p) => resolve(&cfg, p),
            None => {
                // 定義が無くても暦の決まりは出す
                let empty = Pipelines::default();
                let (r, _) = resolve(
                    &FlowConfig {
                        rules: cfg
                            .rules
                            .iter()
                            .filter(|r| r.kind == RuleKind::Calendar)
                            .cloned()
                            .collect(),
                        ..cfg.clone()
                    },
                    &empty,
                );
                (r, Vec::new())
            }
        };
        problems.extend(resolve_problems);
        let dirty = std::mem::take(&mut inner.dirty);
        let cadence = Duration::from_secs(cfg.cadence_minutes as u64 * 60);

        // 決まりごとに読み直す
        if let Some(p) = &pipelines {
            for rule in rules.iter().filter(|r| r.rule.kind != RuleKind::Calendar) {
                let every = rule
                    .rule
                    .refresh_minutes
                    .map(|m| Duration::from_secs(m as u64 * 60))
                    .unwrap_or(cadence);
                // 周回の間隔ちょうどで読み直せるよう、少し手前で期限にする
                let due = inner
                    .records
                    .get(&rule.rule.id)
                    .is_none_or(|r| age(now, r.at) + Duration::from_secs(30) >= every);
                if !due && !dirty {
                    continue;
                }
                let mut s = ReadStats::default();
                match read::read_rule(client, rule, p, today, &cal, cfg.lookback_days, &mut s).await
                {
                    Ok(r) => {
                        inner.records.insert(
                            rule.rule.id.clone(),
                            RuleRecords {
                                at: now,
                                records: Arc::new(r.records),
                                truncated: r.truncated,
                                problems: r.problems,
                            },
                        );
                    }
                    Err(e) => {
                        failed = true;
                        tracing::warn!(rule = %rule.rule.id, error_kind = e.error_kind(), "flow: 決まりの読み取りに失敗しました");
                        problems.push(match inner.records.get(&rule.rule.id) {
                            Some(_) => format!(
                                "{}（{}）: HubSpot を読めなかったので、前に読めた結果を出しています",
                                rule.rule.id, rule.rule.label
                            ),
                            None => format!(
                                "{}（{}）: HubSpot を読めず、まだ一度も判定できていません",
                                rule.rule.id, rule.rule.label
                            ),
                        });
                    }
                }
                stats.add(s);
            }
            // 範囲より前の件数 (決まりごとに 6 時間おき。1 周に数えるのは RANGE_PER_CYCLE まで)
            if dirty {
                inner.range.clear();
            }
            let stale_range: Vec<&ResolvedRule> = rules
                .iter()
                .filter(|r| counts_out_of_range(r))
                .filter(|r| {
                    inner
                        .range
                        .get(&r.rule.id)
                        .is_none_or(|(_, at)| age(now, *at) >= RANGE_TTL)
                })
                .take(RANGE_PER_CYCLE)
                .collect();
            for rule in stale_range {
                let mut s = ReadStats::default();
                match read::count_out_of_range(
                    client,
                    rule,
                    p,
                    today,
                    &cal,
                    cfg.lookback_days,
                    &mut s,
                )
                .await
                {
                    Ok(Some(n)) => {
                        inner.range.insert(rule.rule.id.clone(), (n, now));
                    }
                    Ok(None) => {
                        inner.range.remove(&rule.rule.id);
                    }
                    // 数えられなければ前の値を残し、次の周回で数え直す
                    Err(e) => {
                        tracing::warn!(rule = %rule.rule.id, error_kind = e.error_kind(), "flow: 範囲より前の件数を数えられませんでした")
                    }
                }
                stats.add(s);
            }
        }

        // HR_HR 側の記録 (使う決まりがあるときだけ、周回ごとに 1 回)
        let mut old_records = false;
        if rules.iter().any(|r| r.uses_records()) {
            match audit {
                Some(a) => match records::all(a).await {
                    Ok(v) => inner.own_records = Some(v),
                    Err(_) => {
                        failed = true;
                        old_records = true;
                        tracing::warn!("flow: HR_HR 側の記録を読めませんでした");
                    }
                },
                None => {
                    failed = true;
                    old_records = true;
                }
            }
            if rules.iter().any(|r| r.uses_listing_records()) {
                let own = inner.own_records.clone().unwrap_or_default();
                let now_in: Vec<Arc<Vec<_>>> = rules
                    .iter()
                    .filter(|r| r.uses_listing_records())
                    .filter_map(|r| inner.records.get(&r.rule.id))
                    .map(|r| r.records.clone())
                    .collect();
                let deals: HashSet<&str> = now_in
                    .iter()
                    .flat_map(|r| r.iter().map(|x| x.id.as_str()))
                    .collect();
                let mut s = ReadStats::default();
                match read::complete_listing_records(
                    client,
                    &records::listings_with_records(&own, &deals),
                    &mut s,
                )
                .await
                {
                    Ok(v) => inner.complete_listings = v,
                    Err(e) => {
                        failed = true;
                        tracing::warn!(
                            error_kind = e.error_kind(),
                            "flow: 取引の求人を読めませんでした"
                        );
                        problems.push("取引に結び付いた求人を読めなかったので、掲載前の確認がそろったかは前の結果で判定しています".to_string());
                    }
                }
                stats.add(s);
            }
            if inner.own_records.is_none() {
                problems.push(
                    "HR_HR 側の記録（初回 MTG の予定日など）を読めないため、それを使う決まりを判定できません"
                        .to_string(),
                );
            }
        }

        // 判定 (全部の決まりを、最後に読めた記録で)
        let done = self.done_set();
        let empty = Arc::new(Vec::new());
        let ctx = DetectCtx {
            now,
            cal: &cal,
            roles: &cfg.roles,
            role_candidates: &cfg.role_candidates,
            owners: &owners,
            fallback_email: &fallback_email(&cfg),
            portal_id,
            done: &done,
            default_lookback_days: cfg.lookback_days,
        };
        let mut tasks = Vec::new();
        let mut deal_owners: HashMap<String, String> = HashMap::new();
        for rule in &rules {
            let rec = inner.records.get(&rule.rule.id);
            let mut records = rec
                .map(|r| r.records.clone())
                .unwrap_or_else(|| empty.clone());
            if rule.uses_records() {
                // 記録が読めないまま「空」とみなすと、間違った「やること」が出る
                let Some(own) = &inner.own_records else {
                    continue;
                };
                records::attach(
                    Arc::make_mut(&mut records).as_mut_slice(),
                    own,
                    &inner.complete_listings,
                );
                if old_records {
                    problems.push(format!(
                        "{}（{}）: HR_HR 側の記録を読めなかったので、前に読めた記録で出しています",
                        rule.rule.id, rule.rule.label
                    ));
                }
            }
            if rule.rule.kind != RuleKind::Calendar && rec.is_none() {
                continue;
            }
            let out = detect(rule, &records, &ctx);
            if rec.is_some_and(|r| age(now, r.at) < OWNER_MAX_AGE) {
                let by_id: HashMap<&str, &str> = records
                    .iter()
                    .filter_map(|r| {
                        let o = owners.get(r.prop("hubspot_owner_id")?)?;
                        Some((r.id.as_str(), o.email.as_str()))
                    })
                    .collect();
                for t in out
                    .tasks
                    .iter()
                    .filter(|t| t.object_type == super::FlowObjectType::Deal)
                {
                    if let Some(e) = by_id.get(t.object_id.as_str()) {
                        deal_owners.insert(t.key.clone(), e.to_string());
                    }
                }
            }
            tasks.extend(out.tasks);
            if let Some(r) = rec {
                problems.extend(r.problems.iter().cloned());
                if r.truncated {
                    problems.push(format!(
                        "{}（{}）: 件数が多く、読み取りの上限で途中までしか数えていません",
                        rule.rule.id, rule.rule.label
                    ));
                }
            }
            if out.missing_start > 0 {
                problems.push(format!(
                    "{}（{}）: 始まりの日時が読めない取引が {} 件あります（やることには出していません）",
                    rule.rule.id, rule.rule.label, out.missing_start
                ));
            }
        }
        for rule in &rules {
            if let Some((n, at)) = inner.range.get(&rule.rule.id).filter(|(n, _)| *n > 0) {
                let days = rule.rule.lookback_days.unwrap_or(cfg.lookback_days);
                problems.push(format!(
                    "{}（{}）: {days} 日より前から止まっている取引が {n} 件あります（やることには出していません。{}時点、目安）",
                    rule.rule.id,
                    rule.rule.label,
                    at.format("%m/%d %H:%M")
                ));
            }
        }
        sort_tasks(&mut tasks);
        let owner_emails = owners
            .iter()
            .map(|(id, o)| (id.clone(), o.email.to_ascii_lowercase()))
            .collect();
        drop(inner);
        let snap = Snapshot {
            as_of: Some(now),
            failed,
            problems,
            tasks,
            cadence_minutes: cfg.cadence_minutes,
            stats,
            owner_emails,
            deal_owners,
            made_at: Some(Instant::now()),
        };
        if let Ok(mut s) = self.snapshot.write() {
            *s = snap;
        }
        stats
    }

    /// 応答を作る (担当者・つなぎ目で絞り、「済み」を押した行を外す)
    pub fn response(
        &self,
        now: DateTime<FixedOffset>,
        filter: impl Fn(&FlowTask) -> bool,
    ) -> FlowTasksResponse {
        if !self.enabled {
            return FlowTasksResponse {
                enabled: false,
                ..Default::default()
            };
        }
        let snap = self.snapshot();
        let stale = match snap.as_of {
            None => true,
            Some(at) => {
                snap.failed
                    || (now - at).num_seconds() > 2 * snap.cadence_minutes.max(1) as i64 * 60
            }
        };
        let mut problems = snap.problems.clone();
        if snap.as_of.is_none() {
            problems.insert(
                0,
                "まだ 1 回も確かめていません。数分後に開き直してください".into(),
            );
        }
        FlowTasksResponse {
            as_of: snap
                .as_of
                .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
                .unwrap_or_default(),
            stale,
            enabled: true,
            problems,
            tasks: snap
                .tasks
                .into_iter()
                .filter(|t| !self.is_done(&t.key))
                .filter(|t| filter(t))
                .collect(),
        }
    }
}

/// 範囲より前の件数を数える決まりか (取り込みの集計と、元の日が過ぎたら消える決まりは数えない)
fn counts_out_of_range(rule: &ResolvedRule) -> bool {
    use super::rules::{Aggregate, Condition, DateSource};
    if rule.rule.kind == RuleKind::Calendar
        || rule.rule.aggregate == Some(Aggregate::ImportName)
        || rule.record_dated()
    {
        return false;
    }
    let base = match &rule.rule.date {
        Some(DateSource::Property { property }) => Some(property.as_str()),
        _ => None,
    };
    !rule.rule.conditions.iter().any(
        |c| matches!(c, Condition::DateNotPassed { property } if Some(property.as_str()) == base),
    )
}

fn load_settings(audit: &AuditDb) -> Option<StoredSettings> {
    let rows = audit
        .turso()
        .query(
            "SELECT value, updated_by, updated_at FROM flow_settings WHERE key = ?1",
            &[&SETTINGS_KEY],
        )
        .ok()?;
    let Some(row) = rows.into_iter().next() else {
        return Some(StoredSettings::default());
    };
    let s = |k: &str| {
        row.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let parsed = FlowConfig::parse(&s("value"));
    Some(StoredSettings {
        unreadable: parsed.is_err(),
        config: parsed.ok(),
        updated_by: s("updated_by"),
        updated_at: s("updated_at"),
    })
}

/// 設定を保存する (管理者だけ。書き込みはこのときだけ)
pub fn save_settings(
    audit: &AuditDb,
    cfg: &FlowConfig,
    by: &str,
) -> Result<StoredSettings, String> {
    let value = serde_json::to_string(cfg).map_err(|e| e.to_string())?;
    let at = chrono::Utc::now().to_rfc3339();
    audit.turso().execute(
        "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
        &[&SETTINGS_KEY, &value, &by, &at],
    )?;
    Ok(StoredSettings {
        config: Some(cfg.clone()),
        unreadable: false,
        updated_by: by.to_string(),
        updated_at: at,
    })
}

/// 「済み」の印を 1 行足す
pub fn save_mark(audit: &AuditDb, key: &str, by: &str) -> Result<(), String> {
    let at = chrono::Utc::now().to_rfc3339();
    audit.turso().execute(
        "INSERT OR IGNORE INTO flow_task_marks (key, marked_by, marked_at) VALUES (?1, ?2, ?3)",
        &[&key, &by, &at],
    )
}

/// 起動時に周回を始める (`FLOW_ENABLED` が無ければ何もしない。HubSpot も読まない)
pub fn spawn_worker(state: Arc<crate::AppState>) {
    start_worker(FlowState::global(), state);
}

/// 周回を始めたら true。止めてあれば何も読まずに false
pub(crate) fn start_worker(flow: Arc<FlowState>, state: Arc<crate::AppState>) -> bool {
    if !flow.enabled {
        tracing::info!("流れの見張り役: 無効 (FLOW_ENABLED)");
        return false;
    }
    let Some(client) = state.crm_hubspot() else {
        tracing::info!("流れの見張り役: 無効 (HubSpot の鍵が無い)");
        return false;
    };
    let client = client.background();
    let portal = crate::hubspot::deep_link::hubspot_portal_id();
    tracing::info!("流れの見張り役: 有効");
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_DELAY).await;
        if let Some(audit) = state.audit.as_ref() {
            flow.load_marks(audit).await;
        }
        loop {
            let started = Instant::now();
            let now = chrono::Utc::now().with_timezone(&jst());
            let stats = {
                let _task = crate::mem_watch::task("flow.cycle");
                flow.run_cycle(&client, state.audit.as_ref(), now, &portal)
                    .await
            };
            let snap = flow.snapshot();
            tracing::info!(
                searches = stats.searches,
                other_calls = stats.other_calls,
                tasks = snap.tasks.len(),
                problems = snap.problems.len(),
                failed = snap.failed,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "流れの見張り役: 周回しました"
            );
            let pre = {
                let _task = crate::mem_watch::task("flow.prebuild");
                super::drafts::build::Drafts::global()
                    .prebuild(&state, &flow)
                    .await
            };
            if pre != Default::default() {
                tracing::info!(
                    built = pre.built,
                    carried = pre.carried,
                    calls = pre.calls,
                    "流れの見張り役: 下書きを先に作りました"
                );
            }
            let wait = Duration::from_secs(snap.cadence_minutes.max(5) as u64 * 60);
            tokio::time::sleep(wait.saturating_sub(started.elapsed())).await;
        }
    });
    true
}
