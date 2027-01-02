//! 背景の周回と、今の「やること」の一覧 (プロセス内だけ。保存しない)。
//!
//! - `FLOW_ENABLED=1` のときだけ動く。無ければ HubSpot を 1 回も読まない
//! - 周回ごとに: 設定を読む (監査 Turso の `flow_settings`、60 秒覚える) → パイプライン定義 (6 時間おき) と
//!   担当者の一覧 (30 分おき) → 決まりごとに読み直す (間隔は `refresh_minutes`、無ければ周回ごと) → 判定
//! - 決まり 1 つの読み取りに失敗しても、ほかの決まりは止めない。失敗した決まりは前の記録のまま判定し、
//!   `stale` と `problems` に出す (やることが全部消えたように見せない)
//! - 範囲より前の件数は 6 時間おきに Search の total だけで数え、`problems` に出す
//! - 単一インスタンス前提 (一覧・「済み」の印の写しはプロセス内)

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset};
use tokio::sync::Mutex;

use super::detect::{detect, jst, sort_tasks, BusinessCalendar, DetectCtx, FlowRecord, OwnerInfo};
use super::drafts::premeeting::{unsure_text, InviteSent};
use super::external::{self, ExternalPromise, PhoneRead, PromiseRead};
use super::read::{self, ReadStats};
use super::records::{self, FlowRecordValue};
use super::rules::{
    check_properties, parse_confirmed_roles, resolve, unit_of_lead, Aggregate, Condition,
    FlowConfig, HoldingSpec, ObjectProperties, Pipelines, RecordSource, ResolvedRule, RuleKind,
};
use super::{FlowObjectType, FlowTask, FlowTasksResponse};
use crate::audit::AuditDb;
use crate::crm::apo_judge::trial;
use crate::db::turso_http::ToSqlTurso;
use crate::hubspot::{HubSpotClient, HubSpotError};

/// パイプライン定義を読み直す間隔
const PIPELINES_TTL: Duration = Duration::from_secs(6 * 3600);
/// 担当者の一覧を読み直す間隔 (仮)
const OWNERS_TTL: Duration = Duration::from_secs(30 * 60);
/// 同じ会社の取引を読み直すまでの時間 (キャンセルが見えるまでの遅れ)
const COMPANY_DEALS_TTL: Duration = Duration::from_secs(3600);
/// 同じ会社の取引の一部が返らない回に、前に全部を確かめた結果を使ってよい長さ (仮)。
/// 過ぎたら「確かめられない」にして、やることから外して数える
pub const COMPANY_CARRY_LIMIT: Duration = Duration::from_secs(24 * 3600);
/// 「再契約の先」の一覧と同じ決まりの答え (D150) を、前の周回から使ってよい長さ (仮)。
/// 過ぎたら確かめ直す (架電禁止が後から付いた会社は、そのときに行が消える)
pub const WINBACK_CARRY_LIMIT: Duration = Duration::from_secs(24 * 3600);
/// 1 周に「再契約の先」の決まりで確かめる取引の上限 (仮。D150)。残りは「確かめ中」に数え、行は出さない。
/// 確かめる 1 回は、関連 2 回と、同じ会社のほかの取引のまとめ読み (100 件ずつ。取引の多い会社は全部) から。
/// 答えはプロセスの中だけに持つので、デプロイのたびに確かめ直す。起動から 2 周 (約 30 分) で出そろうよう、
/// 50 件から増やした (D198。Search は増えない)
pub const WINBACK_CHECKS_PER_CYCLE: usize = 400;
/// 1 周の枠が余ったとき、確かめてからこの長さを過ぎた答えを確かめ直す (仮。[`WINBACK_CARRY_LIMIT`] の数時間前から少しずつ)
pub const WINBACK_REFRESH_AFTER: Duration = Duration::from_secs(20 * 3600);
/// 範囲より前の件数を数え直す間隔
const RANGE_TTL: Duration = Duration::from_secs(6 * 3600);
/// 範囲より前の件数を 1 周に数える決まりの数 (1 周の呼び出しの山を下げるため分ける。仮)
pub const RANGE_PER_CYCLE: usize = 6;
/// 1 周の Search の目安の上限 (仮)。担当ごとの件数 (J04) は周回の外で数えるので、この枠に入れない
pub const CYCLE_SEARCH_BUDGET: u32 = 30;
/// 1 周の裏の読み取りで、混んでいる (429) ときに延ばして待つ時間の合計 (仮。D136)。
/// 起動の直後の混雑で 1 秒 × 2 回のやり直しが尽き、決まりが 1 周読めなかったことがあった。
/// 普段の周回は 1 分ほどで、延ばす分を足しても 15 分の周回の間隔に収める
pub const CYCLE_RATE_LIMIT_PATIENCE: Duration = Duration::from_secs(4 * 60);
/// 範囲より前の件数を数える Search の、1 周の枠 (仮)。普段の枠 ([`CYCLE_SEARCH_BUDGET`]) とは別に持つ (D135)。
/// 普段の周回だけで枠を使い切り、範囲より前の件数を 1 度も数えられないことがあったため
pub const RANGE_SEARCH_BUDGET: u32 = 6;
/// 担当ごとの件数を続けて数える時間の上限 (仮)。過ぎたらやめ、残りは次の周回のあとに数える (周回を止めない)
const OWNER_COUNTS_LIMIT: Duration = Duration::from_secs(8 * 60);
/// 設定を覚える時間
const SETTINGS_TTL: Duration = Duration::from_secs(60);
/// 「済み」の印を残す日数 (これより古い印は監査の掃除で消える)
pub const MARK_KEEP_DAYS: i64 = 180;
/// 起動してから最初の周回まで
const FIRST_DELAY: Duration = Duration::from_secs(90);
/// 取引の担当が、これより前に読んだものなら担当とみなさない (前の担当に見せ続けないため。仮)
const OWNER_MAX_AGE: Duration = Duration::from_secs(90 * 60);
/// HR_HR の中の計算を読めないとき、前に受け取った分を出し続ける時間 (仮)。
/// 過ぎたら出すのをやめる (古いメールの記録だけで「見つからない」と言い続けないため)
const FED_KEEP: Duration = Duration::from_secs(60 * 60);
/// 応募の報告の計算が、メールの読み直しを待つ上限 (仮)
const REPORTS_WAIT: Duration = Duration::from_secs(45);
/// 設定のキー
pub const SETTINGS_KEY: &str = "config";
/// 担当の対応表 (3-2) が確かめた役割を入れる鍵 (JSON: 役割名 → メール)
pub const ROLES_KEY: &str = "roles";
/// 配る前の預かり役を入れる鍵 (D287)。この役割を知らない前の版に戻しても、`roles` がそのまま読めるよう分ける
pub const HOLDERS_KEY: &str = "holders";

/// `FLOW_ENABLED` が `1` / `true` / `on` / `yes` か
/// `now` から見た経過時間 (時計が戻ったときは 0)。周回の時刻を引数で受けるので、試験でも同じに動く
fn age(now: DateTime<FixedOffset>, at: DateTime<FixedOffset>) -> Duration {
    (now - at).to_std().unwrap_or_default()
}

pub fn enabled_from(v: Option<&str>) -> bool {
    v.map(|v| v.trim().to_ascii_lowercase())
        .is_some_and(|v| v == "1")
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
    /// 担当の対応表 (3-2) が確かめた役割 (鍵 `roles`)。決まりの表の roles より先に使う
    pub confirmed_roles: Option<BTreeMap<String, String>>,
    /// 鍵 `roles` があるが読めなかった (決まりの表の roles を使っている)
    pub roles_unreadable: bool,
    /// 鍵 `holders` (預かり役) があるが読めなかった。ほかの確かめた役割はそのまま使う
    pub holders_unreadable: bool,
    /// 名前の分かっているユニット (確かめた所属と、担当の対応表の候補から)
    pub units: BTreeSet<String>,
    /// 確かめたユニットの所属 (鍵 `unit_members`)。使うときは `units::load` を通す
    pub unit_members: Vec<super::units::Member>,
    /// 所属を保存した時刻 (保存の前に、ほかの保存が入っていないかを見る印)
    pub unit_members_version: String,
    /// 鍵 `unit_members` があるが読めなかった
    pub unit_members_unreadable: bool,
}

/// 決まり 1 つの最後に読めた記録
#[derive(Debug, Clone)]
struct RuleRecords {
    /// 次に読む時刻を決める元 (初めて読んだときは周回をずらすために前へずらす)
    at: DateTime<FixedOffset>,
    /// 実際に読んだ時刻 (古い読み取りの注意に出す)
    read: DateTime<FixedOffset>,
    records: Arc<Vec<FlowRecord>>,
    truncated: bool,
    problems: Vec<String>,
    /// 「再契約の先」の決まりで外した・確かめられなかった件数 (D150・D152)。確かめの続きで入れ替えるので、注意の文とは分けて持つ
    winback: WinbackCounts,
    /// 前に読んだときの Search の回数 (次に読む周回の見込みに使う。D198 の 6)
    searches: u32,
}

/// HR_HR の中の計算から受け取った記録 (読めなければ、人に見せる理由)
/// 記録に添える注意 (集計が古いなど) も一緒に渡す
pub type Fed = Result<(Vec<FlowRecord>, Vec<String>), String>;

pub type Owners = Arc<HashMap<String, OwnerInfo>>;
/// 担当者ID → (一番早い記録に件数を載せたもの, 数えた時刻)
type OwnerCounts = HashMap<String, (Vec<FlowRecord>, DateTime<FixedOffset>)>;

/// 議事の約束の元 (取引の一覧とシート) を取り直してよい時 (日本時間。営業日だけ)
const PROMISES_HOURS: std::ops::Range<u32> = 7..19;
/// 朝の取り直しが失敗したとき、やり直してよいのはこの時より前
const PROMISES_RETRY_UNTIL_HOUR: u32 = 9;
/// 1 日に試す回数 (最初の 1 回 + やり直し 2 回)
const PROMISES_MAX_TRIES: u32 = 3;
/// やり直すまでに空ける時間
const PROMISES_RETRY_AFTER: chrono::Duration = chrono::Duration::minutes(15);
/// 起動してから取り直すまで待つ時間
const PROMISES_BOOT_WAIT: Duration = Duration::from_secs(5 * 60);
/// 議事の約束を、これより長く組み立て直せていなければ、いつの分かを添える (仮)
const PROMISES_STALE: Duration = Duration::from_secs(2 * 60 * 60);
/// 議事の約束の材料が、これより長く (営業日) 増えていなければ注意を出す (仮)
const SOURCE_STALE_BUSINESS_DAYS: u32 = 3;

/// 電話の要約・MTG の議事が増えていないときの注意の文。増えていれば None
pub(crate) fn source_days_note(
    days: &crate::handlers::job_copy_live::SourceDays,
    cal: &BusinessCalendar,
    today: chrono::NaiveDate,
) -> Option<String> {
    let stale = |d: Option<chrono::NaiveDate>| {
        d.filter(|d| cal.between(*d, today) > SOURCE_STALE_BUSINESS_DAYS)
            .map(|d| d.format("%m/%d").to_string())
    };
    let parts: Vec<String> = [
        stale(days.summary).map(|d| format!("電話の要約は {d} の分まで")),
        stale(days.minutes).map(|d| format!("MTG の議事は {d} の分まで")),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| {
        format!(
            "{}です（そのあとの分が増えていないので、約束が出ないことがあります）",
            parts.join("、")
        )
    })
}
/// 電話の要約を読めない間、前の電話の約束を残す日数 (古い宿題の決まりと同じ)
const PHONE_KEEP_DAYS: i64 = 14;

/// 電話の要約を読みに行って失敗している
pub(crate) const PHONE_UNREAD: &str = "電話の約束を読めていません";
/// 電話の要約をまだ読みに行っていない (起動の直後など)
pub(crate) const PHONE_NOT_YET: &str = "電話の約束をまだ読んでいません";
/// 電話の要約は読めたが、要約の入った電話が 1 件も無い
pub(crate) const PHONE_EMPTY: &str =
    "電話の要約は読めましたが、中身の入ったものが 1 件もありません";

/// 電話の要約 (電話の約束の元) の今の様子
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum PhoneState {
    /// 読めている。まだ一度も組み立てていないときもこれ
    #[default]
    Ok,
    /// 読めたが、要約の入った電話が無い
    Empty,
    /// まだ読みに行っていない
    NotYet,
    /// 読みに行って失敗した (電話の約束は前に読めた分)
    Failed,
}

impl PhoneState {
    fn note(self) -> Option<String> {
        match self {
            Self::Ok => None,
            Self::Empty => Some(format!("{PHONE_EMPTY}（電話の約束は出ません）")),
            Self::NotYet => Some(format!("{PHONE_NOT_YET}（次の見直しで読みます）")),
            Self::Failed => Some(format!(
                "{PHONE_UNREAD}（前に読めた分があれば、それを出しています）"
            )),
        }
    }
}

/// 議事の約束 (HubSpot の Search ではなく、案件管理とコンサルKPI の手元の記録から)
#[derive(Default)]
struct Promises {
    list: Vec<ExternalPromise>,
    read_at: Option<Instant>,
    stamp: Option<crate::handlers::job_copy_live::PromiseStamp>,
    phone: PhoneState,
    /// 最後に取り直しを始めた時刻・その日に始めた回数・全部読めたか
    refresh: Option<(DateTime<FixedOffset>, u32, bool)>,
    /// 直近の引き直しが失敗した理由 (人に見せる文。前に読めた一覧はそのまま使う)
    problem: Option<String>,
    /// 組み立てを裏で走らせている (周回は待たない。同時に 1 本だけ)
    building: bool,
    /// 電話の要約・MTG の議事が、いつの分まであるか (最後に組み立てた時)
    days: crate::handlers::job_copy_live::SourceDays,
    /// 最後に組み立てた、または記録が変わっていないと確かめた時刻。
    /// これが古いのに前の一覧を出し続けているときは、いつの分かを添える
    checked_at: Option<Instant>,
    /// 組み立ての最中に取り直した結果。終わったら、これでもう 1 回組み立てる
    pending_phone: Option<PhoneRead>,
}

#[derive(Default)]
struct Inner {
    pipelines: Option<(DateTime<FixedOffset>, Pipelines)>,
    /// HubSpot にある項目の名前 (定義と同じ間隔で読み直す)
    properties: Option<(DateTime<FixedOffset>, ObjectProperties)>,
    owners: Option<(DateTime<FixedOffset>, Owners)>,
    records: HashMap<String, RuleRecords>,
    /// 範囲より前の件数 (決まりID → (件数, 数えた時刻))
    range: HashMap<String, (u64, DateTime<FixedOffset>)>,
    /// 範囲より前の記録 (`count_old` の決まり。決まりID → (記録, 読んだ時刻))。判定が件数だけを数える
    old: HashMap<String, (Vec<FlowRecord>, DateTime<FixedOffset>)>,
    /// `old` のうち、1 周の枠を超えて途中までしか読めなかった決まり
    old_cut: HashSet<String>,
    /// 最後に読めた HR_HR 側の記録
    own_records: Option<Vec<FlowRecordValue>>,
    /// 「まだ入っていない」と入れた請求のうち期日を過ぎたもの (最後に読めた行と注意。J16e、[`super::hand::unpaid`])
    unpaid: Option<(Vec<FlowRecord>, Vec<String>)>,
    /// HubSpot の債権管理 (入金が済んだかの正。D196)
    receivables: super::receivables::Held,
    /// 求人ごとの記録が、対象の求人の全部にそろっている取引 (最後に読めたもの)
    complete_listings: HashSet<String>,
    /// 同じ会社のほかの取引 (取引ID → 一覧。確かめられなければ None)。キャンセル・次の契約を見る決まりが使う
    company_deals: HashMap<String, CompanyEntry>,
    /// 取引が最後に成約・納品管理へ入った日時 (前の契約の「送った」・締結を見分ける。D182)
    closed: HashMap<String, Closed>,
    /// 担当ごとの件数 (決まりID → 担当者ID → (一番早い記録に件数を載せたもの, 数えた時刻))
    owner_counts: HashMap<String, OwnerCounts>,
    /// 周回のあとで数える、担当ごとの件数 ([`FlowState::count_owners`])
    owner_jobs: Vec<OwnerJob>,
    /// 直近に数えたとき、HubSpot を読めずに途中で止まった決まり
    owner_failed: HashSet<String>,
    /// 直近に数えたとき、数え残した担当者の人数 (決まりID → 人数。ログに出す)
    owner_left: HashMap<String, usize>,
    /// キャンセルの相談のある取引の今の値 (最後に読めたもの。D286)
    cancel_deals: HashMap<String, FlowRecord>,
    /// 再架電日が来た取引を分けた結果 (1 日 1 回、周回のあとで読む。D247)
    recall: super::recall::Recall,
    /// 周回のあとで `recall` を読む仕事
    recall_job: Option<RecallJob>,
    /// 直近に読めなかった時刻。1 時間あけて読み直す
    recall_failed: Option<DateTime<FixedOffset>>,
    /// 応募の一次対応を分けた相手 (D245)
    assigned: super::volume::Assignments,
    /// 決まりの表が変わった (次の周回は全部読み直す)
    dirty: bool,
    /// 全部の決まりを一度は読もうとした (それまでは応答の as_of を空にし、「0 件」と読ませない)
    ever_complete: bool,
    /// 読もうとして読めなかった決まり (読めなくても、ほかの決まりの結果と as_of は出す)
    attempted: HashSet<String>,
}

/// 取引 1 件の、最後に成約・納品管理へ入った日時の覚え
struct Closed {
    /// 読んだときの、今のステージに入った時刻。動いていなければ読み直さない
    entered: Option<DateTime<FixedOffset>>,
    closed: Option<DateTime<FixedOffset>>,
}

/// 取引 1 件の、同じ会社の取引の覚え
struct CompanyEntry {
    /// 最後に読んだ結果 (一部の取引が返らなかった回のものもある)
    latest: read::DealCompanies,
    /// 最後に全部を確かめられた結果と、その時刻 (一部が返らない回に、[`COMPANY_CARRY_LIMIT`] まで使う)
    verified: Option<(read::DealCompanies, DateTime<FixedOffset>)>,
    /// 最後に読んだ時刻 (読み直しの間隔に使う)
    at: DateTime<FixedOffset>,
}

/// 担当ごとの件数を数える仕事 (決まり 1 つ分。周回が作る)
struct OwnerJob {
    rule: ResolvedRule,
    property: String,
    pipelines: Pipelines,
    cal: BusinessCalendar,
    today: chrono::NaiveDate,
    lookback: u32,
    split: Option<chrono::NaiveDate>,
    /// 数える担当者 (まだ数えていない人が先)。[`ORPHANS`] は退職した人の名前のまま・担当が空の取引 (D193)
    todo: Vec<String>,
    /// 退職した担当者 ([`ORPHANS`] を数えるときに使う)
    retired: Vec<String>,
}

impl Inner {
    /// 再架電日が来た取引の 3 つの決まりに、前に読んだ結果を入れる (D247)。件数が多いので、読むのは 1 日 1 回、
    /// 周回のあと (`count_owners`)。読めていなければ true
    #[allow(clippy::too_many_arguments)]
    fn place_recall(
        &mut self,
        rules: &[ResolvedRule],
        pipelines: Option<&Pipelines>,
        owners: &Owners,
        cal: &BusinessCalendar,
        cfg: &FlowConfig,
        now: DateTime<FixedOffset>,
        dirty: bool,
    ) -> bool {
        self.recall_job = None;
        if dirty {
            self.recall = Default::default();
            self.recall_failed = None;
        }
        let due = (rules.iter()).find(|r| r.rule.source == Some(RecordSource::RecallDue));
        if let (Some(p), Some(rule)) = (pipelines, due) {
            let stale = match (self.recall.at, rule.rule.daily_read_time()) {
                (None, _) => true,
                (Some(at), Some(t)) => daily_read_due(at, now, t),
                (Some(at), None) => age(now, at) >= Duration::from_secs(24 * 3600),
            };
            // 読めなかったら、周回のたびに全部を読み直さず 1 時間あける
            let wait =
                (self.recall_failed).is_some_and(|t| age(now, t) < Duration::from_secs(3600));
            if (stale || self.recall_failed.is_some()) && !wait && !owners.is_empty() {
                self.recall_job = Some(RecallJob {
                    rule: rule.clone(),
                    pipelines: p.clone(),
                    cal: cal.clone(),
                    lookback: cfg.lookback_days,
                    owners: owners.clone(),
                });
            }
        }
        let mut failed = false;
        for rule in rules {
            let Some(source) = rule.rule.source.filter(|s| s.is_recall()) else {
                continue;
            };
            let label = &rule.rule.label;
            let mut problems = Vec::new();
            if self.recall_failed.is_some() {
                failed = true;
                problems.push(format!(
                    "「{label}」: HubSpot を読めなかったので、前に数えた件数を出しています（まだ数えていなければ出していません）"
                ));
            } else if self.recall.at.is_none() {
                problems.push(format!(
                    "「{label}」: {NOT_COUNTED}（これから数え、次の周回で出します）"
                ));
            }
            let records = RuleRecords {
                at: self.recall.at.unwrap_or(now),
                read: self.recall.at.unwrap_or(now),
                records: Arc::new(self.recall.of(source).to_vec()),
                truncated: self.recall.truncated,
                problems,
                winback: WinbackCounts::default(),
                searches: 0,
            };
            self.records.insert(rule.rule.id.clone(), records);
        }
        failed
    }

    /// 前から残っている分をほかの行にまとめ (D249)、事業部長の行をまとめ (D248)、応募を人に分ける (D245)
    #[allow(clippy::too_many_arguments)]
    async fn fit_volume(
        &mut self,
        audit: Option<&AuditDb>,
        rules: &[ResolvedRule],
        cfg: &FlowConfig,
        owners: &Owners,
        cal: &BusinessCalendar,
        today: chrono::NaiveDate,
        done: &HashMap<String, DateTime<FixedOffset>>,
        tasks: &mut Vec<FlowTask>,
        lists: &mut super::volume::Lists,
        problems: &mut Vec<String>,
        folded: &mut HashMap<String, Vec<FoldedRow>>,
    ) -> super::volume::Parts {
        let mut parts = super::volume::Parts::new();
        for rule in rules {
            let Some(spec) = &rule.rule.fold_carried_into else {
                continue;
            };
            let waiting = (self.records.get(&spec.wait_for).into_iter())
                .flat_map(|r| r.records.iter().map(|r| r.id.clone()))
                .collect();
            let prefix = format!("{}:", spec.wait_for);
            let prepared = (done.keys())
                .filter_map(|k| Some(k.strip_prefix(&prefix)?.split(':').next()?.to_string()))
                .collect();
            let hidden = super::volume::fold_carried(
                rule,
                tasks,
                cfg.go_live_date,
                &waiting,
                &prepared,
                folded,
            );
            if hidden > 0 {
                problems.push(format!(
                    "「{}」: 前から残っている {hidden} 件は、次の MTG の準備の行が出るまで待っています（準備の行が出たら、そこに添えます）",
                    rule.rule.label
                ));
            }
        }
        super::volume::batch(
            rules,
            tasks,
            cfg.go_live_date,
            cal,
            today,
            &mut parts,
            lists,
        );
        super::volume::add_counts(rules, tasks, cfg.go_live_date, &mut parts);
        for rule in rules.iter().filter(|r| r.rule.spread.is_some()) {
            let mut people = super::volume::people(rule, &cfg.roles, owners);
            let mut why = "一次対応の担当がまだ選ばれていない";
            if !people.is_empty() && !self.assigned.load(audit, today).await {
                people.clear();
                why = "前に分けた相手をまだ読めていない";
                problems.push(format!("「{}」: {why}{SPREAD_LATER}", rule.rule.label));
            }
            let assigned = &mut self.assigned;
            super::volume::spread(rule, tasks, &people, why, assigned, owners, today, lists);
            self.assigned.save(audit).await;
        }
        parts
    }
}

/// 再架電日が来た取引をまとめて読む仕事 (周回が作る)
struct RecallJob {
    rule: ResolvedRule,
    pipelines: Pipelines,
    cal: BusinessCalendar,
    lookback: u32,
    owners: Owners,
}

/// 担当ごとの件数 (J04) で、退職した人の名前のまま・担当が空の取引をまとめて数える分の鍵 (D193)。
/// 行の key の担当者 ID の代わりにも入る (担当が空の行と同じ)
const ORPHANS: &str = "none";

impl Snapshot {
    /// 2 周回分より古い (まだ一度も回っていないときも)
    pub fn is_old(&self, now: DateTime<FixedOffset>) -> bool {
        self.as_of
            .is_none_or(|at| (now - at).num_seconds() > 2 * self.cadence_minutes.max(1) as i64 * 60)
    }

    /// 担当者の一覧。読み直しの間隔の 2 倍より古ければ使わない (異動した人を前のユニットに入れないため)
    pub fn fresh_owners(&self, now: DateTime<FixedOffset>) -> Option<Owners> {
        self.owners
            .as_ref()
            .filter(|(at, _)| age(now, *at) <= 2 * OWNERS_TTL)
            .map(|(_, o)| o.clone())
    }
}

/// `problems` の文の決まった部分 (朝の知らせが、件数が足りないことを見分けるのに使う)
pub const NEVER_JUDGED: &str = "まだ一度も判定できていません";
pub const CUT_SHORT: &str = "読み取りの上限で途中までしか数えていません";
pub const NOT_COUNTED: &str = "まだ数えていません";
/// 同じ会社の取引を確かめられず、やることから外した取引がある (朝の知らせが拾う)
pub const NOT_VERIFIED: &str = "まだ確かめられていない取引";
/// 応募を分けた相手を読めない周回の注意の後ろ (D245)
const SPREAD_LATER: &str = "ので、人に分けて出していません（次の周回で読み直します）";
/// 読んでから決めた間隔の 2 倍を過ぎた決まりの注意 (D198 の 6)
pub const STALE_NOTE: &str = "検索の多い周回が続き、読み直しが遅れています";
/// 急がない読み取りを次の周回に回した、まだ一度も読んでいない決まりの注意 (D198 の 6)
pub const DEFERRED_NOTE: &str =
    "まだ読んでいません（検索の多い周回では、急がない読み取りを次の周回に回します）";
/// 同じ会社の取引の一部が返らず、前に全部を確かめた結果 (24 時間まで) で出している取引の件数の文
pub const CARRIED_NOTE: &str =
    "同じ会社の取引の一部を読めず、前に確かめた結果（24 時間まで）で判定している取引が";

/// 今の一覧 (応答に使う)
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub as_of: Option<DateTime<FixedOffset>>,
    /// この周回で読めなかったもの (前の結果を出している)
    pub failed: bool,
    pub problems: Vec<String>,
    /// 「済み」にした行も入っている (出すときは [`FlowState::is_done`] で外す)
    pub tasks: Vec<FlowTask>,
    pub cadence_minutes: u32,
    /// 周回 1 回の HubSpot の呼び出し
    pub stats: ReadStats,
    /// owner ID → メール (担当者で絞る用)
    pub owner_emails: HashMap<String, String>,
    /// 「やること」の key → 取引の担当 (`hubspot_owner_id`) のメール (下書きを見せてよい人を決める用)
    pub deal_owners: HashMap<String, String>,
    /// 取引 → 今の契約がいつ始まったか (前の契約で入れた記録を見分ける。D171)
    pub entered: HashMap<String, records::ContractFrom>,
    /// 一覧を作った時刻
    pub made_at: Option<Instant>,
    /// 動かし始める日 (応答で `carried` に分ける)
    pub go_live: Option<chrono::NaiveDate>,
    /// まだ一度も読めていない決まりの数
    pub unread_rules: u32,
    /// 担当者の一覧と、それを読んだ時刻 (まだ読めていなければ None)
    pub owners: Option<(DateTime<FixedOffset>, Owners)>,
    /// 別の決まりの行をまとめた行 (まとめた先の key → まとめた決まりの ID。`fold_into`)
    pub(crate) folded: HashMap<String, Vec<FoldedRow>>,
    /// 行の key → 並べる取引 (ユニット長ごとの「同席するか決める」。開いたときに HubSpot を読まない)
    pub lists: super::volume::Lists,
    /// 1 行にまとめた行の key → 中のまとまり (D248)
    pub parts: super::volume::Parts,
    /// ログに出す、周回の中身 ([`super::cycle_log`])
    pub diag: super::cycle_log::CycleDiag,
}

/// 取引 → 最後の MTG の日 (録画・開催の記録)
pub(crate) type MtgDates = HashMap<String, chrono::NaiveDate>;

/// 見張り役の状態 (プロセスに 1 つ)
pub struct FlowState {
    pub enabled: bool,
    /// 練習の取引だけを見る見張り役 ([`FlowState::for_practice`])
    practice: bool,
    inner: Mutex<Inner>,
    snapshot: std::sync::RwLock<Snapshot>,
    /// 「済み」の印 (key → 済みにした時刻)
    done: std::sync::RwLock<HashMap<String, DateTime<FixedOffset>>>,
    /// 最後の周回で、済みにしたのに動いていないので出し直した行 (key → その「済み」の時刻。D191)
    redo: std::sync::RwLock<HashMap<String, DateTime<FixedOffset>>>,
    settings: std::sync::Mutex<Option<(Instant, StoredSettings)>>,
    /// 周回が 2 つ同時に走らない
    cycle: Mutex<()>,
    promises: std::sync::Mutex<Promises>,
    /// 次の周回で使う、HR_HR の中の計算から受け取った記録 ([`FlowState::feed`])
    fed: std::sync::Mutex<HashMap<RecordSource, Fed>>,
    /// 計上のキャンセルの取引 → 相談で入った承認 (J15b の下書きに写す。D286)
    cancel_approved: std::sync::RwLock<HashMap<String, FlowRecordValue>>,
    /// 最後に読めた MTG の記録 ([`FlowState::set_mtg_dates`])
    mtg_dates: std::sync::Mutex<Option<Arc<MtgDates>>>,
    /// 「済み」の印を監査 DB から読めた (読めるまで周回ごとに読み直す)
    marks_loaded: std::sync::atomic::AtomicBool,
    /// 社内のドメイン ([`FlowState::set_domains`])
    domains: std::sync::RwLock<Vec<String>>,
}

impl FlowState {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            practice: false,
            inner: Mutex::new(Inner::default()),
            marks_loaded: std::sync::atomic::AtomicBool::new(false),
            snapshot: std::sync::RwLock::new(Snapshot::default()),
            done: std::sync::RwLock::new(HashMap::new()),
            redo: std::sync::RwLock::new(HashMap::new()),
            settings: std::sync::Mutex::new(None),
            cycle: Mutex::new(()),
            promises: std::sync::Mutex::new(Promises::default()),
            fed: std::sync::Mutex::new(HashMap::new()),
            cancel_approved: std::sync::RwLock::default(),
            mtg_dates: std::sync::Mutex::new(None),
            domains: std::sync::RwLock::new(Vec::new()),
        }
    }

    /// 練習の取引だけを見る見張り役。本物とは状態を分ける (一覧・読んだ記録・件数が混ざらない)。
    /// 暦の決まりと、HR_HR の中の計算・シートから受け取る決まりは出さない
    pub(crate) fn for_practice() -> Self {
        Self {
            practice: true,
            ..Self::new(true)
        }
    }

    /// 読んだ記録を捨て、次の周回で全部読み直す。`keep_defs` なら、パイプラインの定義・項目の名前・担当者は残す
    pub(crate) async fn start_over(&self, keep_defs: bool) {
        let mut inner = self.inner.lock().await;
        if !keep_defs {
            *inner = Inner::default();
        }
        *inner = Inner {
            pipelines: inner.pipelines.take(),
            properties: inner.properties.take(),
            owners: inner.owners.take(),
            dirty: true,
            ..Default::default()
        };
    }

    /// 次の周回で使う記録を渡す (HubSpot の Search で読まない決まりの分)
    pub fn feed(&self, source: RecordSource, fed: Fed) {
        if let Ok(mut m) = self.fed.lock() {
            m.insert(source, fed);
        }
    }

    /// MTG の記録を渡す。読めなかった回 (`None`) は、前に読めたものを使い続ける
    /// (定期 MTG がステージに入った日からの数え方に戻り、済んだ行が出ないように)
    pub(crate) fn set_mtg_dates(&self, dates: Option<MtgDates>) {
        if let (Some(d), Ok(mut held)) = (dates, self.mtg_dates.lock()) {
            *held = Some(Arc::new(d));
        }
    }

    /// 最後に読めた MTG の記録。一度も読めていなければ `None`
    pub(crate) fn mtg_dates(&self) -> Option<Arc<MtgDates>> {
        self.mtg_dates.lock().ok()?.clone()
    }

    /// 営業日の暦 (休みの日は決まりの表の設定)
    pub async fn calendar(&self, audit: Option<&AuditDb>) -> BusinessCalendar {
        let (days, yearly) = Self::effective(&self.settings(audit).await).holiday_set();
        BusinessCalendar::new(days, yearly)
    }

    /// 今の決まりの表に、この計算を使う決まりがあるか
    pub async fn uses(&self, source: RecordSource, audit: Option<&AuditDb>) -> bool {
        Self::effective(&self.settings(audit).await)
            .rules
            .iter()
            .any(|r| r.enabled && r.source == Some(source))
    }

    /// 再架電日が来た取引を、1 人に 1 日に出す件数 (D247)。架電一覧の並びも同じ数で区切る
    pub(crate) async fn recall_daily_limit(&self, audit: Option<&AuditDb>) -> Option<u32> {
        (Self::effective(&self.settings(audit).await).rules.iter())
            .filter(|r| r.enabled)
            .find_map(|r| r.daily_limit)
    }

    /// 動かし始める日
    pub(crate) async fn go_live(&self, audit: Option<&AuditDb>) -> Option<chrono::NaiveDate> {
        Self::effective(&self.settings(audit).await).go_live_date
    }

    /// 決まり `rule_id` の行を済みにした取引と、どこまでを済みにしたか (番号の末尾に時刻があればその時刻、
    /// 無ければ番号の日)。いくつもあれば一番新しいもの
    pub(crate) fn done_until(&self, rule_id: &str) -> HashMap<String, DateTime<FixedOffset>> {
        let mut out: HashMap<String, DateTime<FixedOffset>> = HashMap::new();
        let Ok(done) = self.done.read() else {
            return out;
        };
        for (deal, start, suffix) in
            (done.keys()).filter_map(|k| super::detect::split_key(rule_id, k))
        {
            let until = (suffix.strip_prefix(super::feeds::UNTIL_KEY))
                .and_then(|s| DateTime::from_timestamp(s.parse().ok()?, 0))
                .map_or(start, |t| t.with_timezone(&jst()));
            let e = out.entry(deal.to_string()).or_insert(until);
            *e = (*e).max(until);
        }
        out
    }

    /// 議事の約束の一覧 (最後に組み立てた分)。一度も組み立てていなければ None
    pub(crate) fn promise_list(&self) -> Option<Vec<ExternalPromise>> {
        let p = self.promises.lock().ok()?;
        p.read_at.is_some().then(|| p.list.clone())
    }

    /// 配る前の預かりの人の見分け方 (J03 の決まり。無ければ既定) と、役割 → メールの表
    pub(crate) async fn holding(
        &self,
        audit: Option<&AuditDb>,
    ) -> (HoldingSpec, BTreeMap<String, String>) {
        let cfg = Self::effective(&self.settings(audit).await);
        let spec = (cfg.rules.into_iter()).find_map(|r| r.holding);
        (spec.unwrap_or_default(), cfg.roles)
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

    /// 周回が覚えている、決まりの記録 (「再契約の先」の答えを含む)。周回の途中 (鍵を持っている間) は待たずに `None`
    pub fn rule_records(&self, rule_id: &str) -> Option<Arc<Vec<FlowRecord>>> {
        let inner = self.inner.try_lock().ok()?;
        inner.records.get(rule_id).map(|r| r.records.clone())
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

    /// 前の契約で入れた記録か (D171)。周回が今のステージを読んでいない取引では false (これまでどおり使う)
    pub fn is_previous_contract(&self, v: &FlowRecordValue) -> bool {
        self.snapshot.read().is_ok_and(|s| {
            s.entered
                .get(&v.deal_id)
                .is_some_and(|from| records::is_previous_contract(v, from))
        })
    }

    /// 計上のキャンセルの取引に、キャンセルの相談で入った承認 (最後の周回の分。D286)
    pub fn cancel_approval_of(&self, deal_id: &str) -> Option<FlowRecordValue> {
        self.cancel_approved.read().ok()?.get(deal_id).cloned()
    }

    pub fn is_done(&self, key: &str) -> bool {
        self.done.read().is_ok_and(|d| d.contains_key(key))
    }

    /// この行に、同じ担当の別の決まりの行がまとまっていれば、その決まりの ID
    pub fn folded_from(&self, key: &str) -> Option<String> {
        Some(self.folded_rows(key).first()?.rule.clone())
    }

    /// この行にまとまっている行の全部
    pub(crate) fn folded_rows(&self, key: &str) -> Vec<FoldedRow> {
        (self.snapshot.read().ok())
            .and_then(|s| s.folded.get(key).cloned())
            .unwrap_or_default()
    }

    /// 済みにしたので出さない行か。「済み」を押せない行 (J10c など) は、前の版で付いた印があっても出す (D189)
    /// 済みにしたのに動いていないので出し直した行 (D191) も、もう一度済みにするまで出す
    pub fn is_hidden(&self, t: &FlowTask) -> bool {
        let at = |m: &std::sync::RwLock<HashMap<String, DateTime<FixedOffset>>>| {
            m.read().ok().and_then(|m| m.get(&t.key).copied())
        };
        let done = at(&self.done);
        t.can_mark_done && done.is_some() && at(&self.redo) != done
    }

    /// 「済み」の印を監査 DB から読み終えたか (読み終えるまでは、済みにした行が残って見えることがある)
    pub(crate) fn marks_ready(&self) -> bool {
        self.marks_loaded.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn mark_done_local(&self, key: &str) {
        self.mark_done_at(key, chrono::Utc::now().with_timezone(&jst()));
    }

    pub(crate) fn mark_done_at(&self, key: &str, at: DateTime<FixedOffset>) {
        if let Ok(mut d) = self.done.write() {
            d.insert(key.to_string(), at);
        }
    }

    /// 「済み」を戻した印を手元からも外す (監査 DB を直したあとに呼ぶ)
    pub fn unmark_done_local(&self, key: &str) {
        if let Ok(mut d) = self.done.write() {
            d.remove(key);
        }
    }

    fn done_set(&self) -> HashMap<String, DateTime<FixedOffset>> {
        self.done.read().map(|d| d.clone()).unwrap_or_default()
    }

    /// 議事の約束の元を取り直す回か。真を返したら、始めたものとして数える。
    ///
    /// - 営業日の 7〜19 時に、今日の分をまだ読んでいなければ読む (ふつうは 7 時の最初の周回。
    ///   周回の間隔が長くても、再起動で手元の値が消えたときも、これで 1 回読む)
    /// - 起動してから 5 分は待つ
    /// - 読めなかったら、9 時までに 15 分以上空けて 2 回までやり直す
    pub(crate) fn promises_refresh_due(
        &self,
        now: DateTime<FixedOffset>,
        uptime: Duration,
        cal: &BusinessCalendar,
    ) -> bool {
        use chrono::Timelike;
        let now = now.with_timezone(&jst());
        if uptime < PROMISES_BOOT_WAIT
            || !PROMISES_HOURS.contains(&now.hour())
            || !cal.is_business_day(now.date_naive())
        {
            return false;
        }
        let Ok(mut p) = self.promises.lock() else {
            return false;
        };
        let tries = match p.refresh {
            Some((at, tries, ok)) if at.date_naive() == now.date_naive() => {
                if ok
                    || tries >= PROMISES_MAX_TRIES
                    || now.hour() >= PROMISES_RETRY_UNTIL_HOUR
                    || now - at < PROMISES_RETRY_AFTER
                {
                    return false;
                }
                tries + 1
            }
            _ => 1,
        };
        p.refresh = Some((now, tries, false));
        true
    }

    /// 取り直しが全部読めたことを覚える (読めなければ、朝のうちはやり直す)
    pub(crate) fn promises_refreshed(&self) {
        if let Ok(mut p) = self.promises.lock() {
            if let Some(r) = &mut p.refresh {
                r.2 = true;
            }
        }
    }

    /// 議事の約束を引き直す。朝の取り直しは待つが、組み立ては裏で走らせて待たない
    /// (運用中の全案件の記録を並べるので、数分かかることがある。周回を止めないため)
    async fn refresh_promises(self: &Arc<Self>, uptime: Duration, audit: Option<&AuditDb>) {
        let _task = crate::mem_watch::task("flow.promises");
        let now = chrono::Utc::now().with_timezone(&jst());
        let (hd, hy) = Self::effective(&self.settings(audit).await).holiday_set();
        let mut phone = PhoneRead::Held;
        if self.promises_refresh_due(now, uptime, &BusinessCalendar::new(hd, hy)) {
            let (all, read) = external::refresh().await;
            phone = read;
            if all {
                self.promises_refreshed();
            }
            tracing::info!(all, "流れの見張り役: 議事の約束の元を取り直しました");
        } else if uptime >= PROMISES_BOOT_WAIT {
            // 取り直しは営業日の朝だけ。休みや夜に再起動すると次の朝まで手元に無いままなので、無いときだけ読む
            phone = external::read_phone_if_missing().await;
            if phone != PhoneRead::Held {
                tracing::info!(
                    ok = phone == PhoneRead::Read,
                    "流れの見張り役: 手元に無かった電話の要約を読みに行きました"
                );
            }
        }
        self.start_promise_build(phone);
    }

    /// 組み立てを裏で始める。走っている最中なら始めず、取り直した結果だけを預ける
    /// (終わったら、預けた結果でもう 1 回組み立てる)。
    pub(crate) fn start_promise_build(self: &Arc<Self>, phone: PhoneRead) {
        {
            let Ok(mut p) = self.promises.lock() else {
                return;
            };
            if p.building {
                if phone != PhoneRead::Held {
                    p.pending_phone = Some(phone);
                }
                return;
            }
            p.building = true;
        }
        let flow = self.clone();
        tokio::spawn(async move {
            let mut phone = phone;
            loop {
                // 組み立ては別のタスクで走らせて、終わり方を見る。どこで落ちても (panic でも)
                // 「走っている最中」の印を戻し、次の周回で走り直す
                let one = {
                    let flow = flow.clone();
                    tokio::spawn(async move { flow.build_promises_once(phone).await })
                };
                let ended = one.await;
                // 結果を入れている最中 (鍵を持ったまま) に落ちると、鍵に壊れた印が残り、
                // 次に始める所がすぐ戻ってしまう。中身は入れ直すので、印を消す
                flow.promises.clear_poison();
                let mut p = flow
                    .promises
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Err(e) = ended {
                    tracing::error!(
                        panicked = e.is_panic(),
                        "流れの見張り役: 議事の約束の組み立てが途中で止まりました (次の周回でやり直します)"
                    );
                    p.problem = Some("組み立てが途中で止まりました。次の周回でやり直します".into());
                    p.pending_phone = None;
                    p.building = false;
                    return;
                }
                match p.pending_phone.take() {
                    Some(next) => phone = next,
                    None => {
                        p.building = false;
                        return;
                    }
                }
            }
        });
    }

    /// 組み立てを 1 回する (手元の記録を集め、組み立て、結果を入れる)
    async fn build_promises_once(&self, phone: PhoneRead) {
        let _task = crate::mem_watch::task("flow.promises.build");
        let since = self.promises.lock().ok().and_then(|p| p.stamp.clone());
        let started = Instant::now();
        let r = external::read(phone, since).await;
        let today = chrono::Utc::now().with_timezone(&jst()).date_naive();
        match &r {
            Ok(Some(read)) => tracing::info!(
                promises = read.list.len(),
                elapsed_ms = started.elapsed().as_millis() as u64,
                phone = ?read.phone,
                has_phone = read.has_phone,
                summary_until = read.days.summary.map(|d| d.to_string()).unwrap_or_default(),
                minutes_until = read.days.minutes.map(|d| d.to_string()).unwrap_or_default(),
                "流れの見張り役: 議事の約束を組み立てました"
            ),
            Ok(None) => {}
            Err(why) => tracing::warn!(
                why = why.as_str(),
                elapsed_ms = started.elapsed().as_millis() as u64,
                "流れの見張り役: 議事の約束を組み立てられませんでした"
            ),
        }
        self.set_promises(r, today);
    }

    /// 引き直した結果を入れる。失敗したら前の一覧を残し、理由を出す。
    /// 電話の要約を読めなければ「無い」とせず、前の電話の約束を残す
    pub(crate) fn set_promises(
        &self,
        r: Result<Option<PromiseRead>, String>,
        today: chrono::NaiveDate,
    ) {
        let Ok(mut p) = self.promises.lock() else {
            return;
        };
        let now = Instant::now();
        match r {
            // 手元の記録が変わっていない
            Ok(None) => {
                p.problem = None;
                p.checked_at = Some(now);
            }
            Ok(Some(r)) => {
                let same = |a: &Option<crate::handlers::job_copy_live::PromiseStamp>| {
                    a.as_ref().and_then(|s| s.summary)
                };
                let read = if r.days.summary.is_some() {
                    PhoneState::Ok
                } else {
                    PhoneState::Empty
                };
                p.phone = match r.phone {
                    PhoneRead::Read => read,
                    PhoneRead::Failed => PhoneState::Failed,
                    // 前に失敗したままで、手元の値も変わっていない
                    PhoneRead::Held
                        if p.phone == PhoneState::Failed
                            && (!r.has_phone || same(&p.stamp) == same(&r.stamp)) =>
                    {
                        PhoneState::Failed
                    }
                    PhoneRead::Held if !r.has_phone => PhoneState::NotYet,
                    PhoneRead::Held => read,
                };
                let mut list = r.list;
                if !r.has_phone {
                    let from = (today - chrono::Duration::days(PHONE_KEEP_DAYS)).to_string();
                    list.extend(
                        std::mem::take(&mut p.list)
                            .into_iter()
                            .filter(|x| !x.from_minutes && x.said_on >= from),
                    );
                }
                p.list = list;
                p.days = r.days;
                p.stamp = r.stamp;
                p.read_at = Some(Instant::now());
                p.checked_at = Some(now);
                p.problem = None;
            }
            Err(why) => p.problem = Some(why),
        }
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

    /// 保存された決まりの表 (無い・読めなければ既定)。確かめた役割は重ねない。
    /// 動かし始める日の無い古い表は使わず、既定の表に、保存した表の役割と fallback だけを写して使う (D140。仮)
    pub fn base_config(s: &StoredSettings) -> FlowConfig {
        match &s.config {
            Some(c) if !c.is_outdated() => c.clone(),
            Some(old) => {
                let mut cfg = FlowConfig::default_rules();
                cfg.roles.extend(old.roles.clone());
                cfg.role_candidates.extend(old.role_candidates.clone());
                if !old.fallback_email.trim().is_empty() {
                    cfg.fallback_email = old.fallback_email.clone();
                }
                cfg
            }
            None => FlowConfig::default_rules(),
        }
    }

    /// 保存した決まりの表について、管理者に知らせること (D140)。保存が無ければ空
    pub fn stored_table_problems(s: &StoredSettings) -> Vec<String> {
        let Some(c) = &s.config else {
            return Vec::new();
        };
        if c.is_outdated() {
            return vec![format!(
                "保存した決まりの表には動かし始める日（go_live_date）が無い古い表なので使わず、既定の決まりの表（{} 本）で動かしています。役割の割り当てと、決まらないときの送り先だけは保存した表のものを使い、ほかの直し（止めた決まり・休み・足したステージなど）は使っていません（決まりの表を保存し直すと、保存した表を使います）",
                FlowConfig::default_rules().rules.len()
            )];
        }
        let missing = c.missing_from_default();
        if missing.is_empty() {
            return Vec::new();
        }
        let labels: Vec<&str> = missing.iter().map(|r| r.label.as_str()).collect();
        vec![format!(
            "保存した決まりの表は既定より {} 本少ないので、その決まりのやることは出ていません（{}）",
            missing.len(),
            labels.join("・")
        )]
    }

    /// 判定に使う決まりの表 (保存された表に、確かめた役割を重ねたもの)
    pub fn effective(s: &StoredSettings) -> FlowConfig {
        let mut cfg = Self::base_config(s);
        for (role, email) in s.confirmed_roles.iter().flatten() {
            cfg.roles.insert(role.clone(), email.trim().to_string());
        }
        cfg
    }

    /// 今このユニットのユニット長 (見せる直前に確かめるので、覚えている値でなく保存された値を読む)。
    /// 読めなければ None (見せない側に倒す)
    pub async fn unit_lead_now(&self, audit: Option<&AuditDb>, unit: &str) -> Option<String> {
        let s = match audit.cloned() {
            Some(a) => tokio::task::spawn_blocking(move || load_settings(&a))
                .await
                .ok()
                .flatten()?,
            None => self.settings(None).await,
        };
        super::units::leads_of(&s)?.remove(unit.trim())
    }

    /// 今この役割だと確かめてある人か (保存された値を読む)。読めなければ false (断る側に倒す)
    pub async fn has_role_now(&self, audit: Option<&AuditDb>, role: &str, email: &str) -> bool {
        let s = match audit.cloned() {
            Some(a) => tokio::task::spawn_blocking(move || load_settings(&a))
                .await
                .ok()
                .flatten(),
            None => Some(self.settings(None).await),
        };
        let email = email.trim();
        s.is_some_and(|s| {
            let who = Self::effective(&s).roles.remove(role);
            !email.is_empty() && who.is_some_and(|w| w.trim().eq_ignore_ascii_case(email))
        })
    }

    /// 退職した担当者の ID (担当者の一覧で有効でない人。まだ一度も読めていなければ空)
    pub async fn retired_owner_ids(&self) -> Vec<String> {
        let inner = self.inner.lock().await;
        let mut ids: Vec<String> = (inner.owners.iter())
            .flat_map(|(_, o)| o.iter())
            .filter(|(_, o)| !o.active)
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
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
    /// 「済み」の印を読む。読めたら true (以後は読まない)
    pub async fn load_marks(&self, audit: &AuditDb) -> bool {
        let audit = audit.clone();
        let since = (chrono::Utc::now() - chrono::Duration::days(MARK_KEEP_DAYS)).to_rfc3339();
        let practice = self.practice;
        let keys = tokio::task::spawn_blocking(move || {
            audit
                .turso()
                .query(
                    "SELECT key, marked_at FROM flow_task_marks WHERE marked_at >= ?1",
                    &[&since],
                )
                .map(|rows| {
                    rows.into_iter()
                        .filter_map(|r| {
                            let text = |k: &str| r.get(k).and_then(|v| v.as_str());
                            // 時刻が読めない印も、済みとして残す
                            let at = text("marked_at")
                                .and_then(super::detect::parse_hubspot_time)
                                .unwrap_or_default();
                            // 練習と本物は、互いの印を見ない
                            let key = text("key")?;
                            let key = match key.strip_prefix(PRACTICE_MARK) {
                                Some(k) if practice => k,
                                None if !practice => key,
                                _ => return None,
                            };
                            Some((key.to_string(), at))
                        })
                        .collect::<Vec<_>>()
                })
        })
        .await;
        match keys {
            Ok(Ok(keys)) => {
                if let Ok(mut d) = self.done.write() {
                    d.extend(keys);
                }
                self.marks_loaded
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                true
            }
            _ => {
                tracing::warn!("flow: 「済み」の印を読めませんでした (次の周回で読み直します)");
                false
            }
        }
    }

    /// 社内のドメイン。社内あてだけのメールを、顧客への案内とみなさないため
    pub(crate) fn set_domains(&self, domains: &[String]) {
        if let Ok(mut d) = self.domains.write() {
            *d = domains.to_vec();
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
        // 裏の読み取りは、混んでいる (429) ときに長く待ってやり直す。延ばす待ちは 1 周で合計この時間まで (D136)
        let patient = client.with_rate_limit_patience(CYCLE_RATE_LIMIT_PATIENCE);
        let client = &patient;
        let mut stats = ReadStats::default();
        let mut problems: Vec<String> = Vec::new();
        let mut failed = false;
        // 「済み」の印は読めるまで周回ごとに読み直す
        if let Some(a) = audit {
            if !self.marks_loaded.load(std::sync::atomic::Ordering::Relaxed)
                && !self.load_marks(a).await
            {
                problems.push(
                    "「済み」の印をまだ読めていません（前に済みにした行が出ていることがあります）"
                        .to_string(),
                );
            }
        }
        trial::load(audit).await;
        if audit.is_some() && !trial::with(|t| t.is_loaded()) {
            problems.push(
                "アポの質の「試しの判定」の控えをまだ読めていません（行に添えていないことがあります）"
                    .to_string(),
            );
        }
        let settings = self.settings(audit).await;
        // 預かり役をまだ読めていない (形が違う・起動してから一度も設定を読めていない)
        let holders_unread = settings.holders_unreadable
            || (audit.is_some() && self.settings.lock().is_ok_and(|g| g.is_none()));
        if settings.unreadable {
            problems
                .push("保存された決まりの表が読めないので、既定の決まりを使っています".to_string());
        }
        for label in settings
            .config
            .iter()
            .filter(|c| !c.is_outdated())
            .flat_map(FlowConfig::rules_without_kept_due)
        {
            problems.push(format!(
                "「{label}」: 保存した決まりの表に期限の新しい欄が無いので、前から残っている分の期限が動かし始める日のままです（決まりの表に欄を足して保存し直すと直ります）"
            ));
        }
        for label in settings
            .config
            .iter()
            .filter(|c| !c.is_outdated())
            .flat_map(FlowConfig::rules_without_live_listing)
        {
            problems.push(format!(
                "「{label}」: 保存した決まりの表に公開中の求人を見る新しい欄が無いので、公開中の求人がある取引も今までの形で出しています（決まりの表に欄を足して保存し直すと直ります）"
            ));
        }
        for label in settings
            .config
            .iter()
            .filter(|c| !c.is_outdated())
            .flat_map(FlowConfig::rules_without_short_contract)
        {
            problems.push(format!(
                "「{label}」: 保存した決まりの表に短い契約の扱いの新しい欄が無いので、短い契約も今までの形で出しています（決まりの表に欄を足して保存し直すと直ります）"
            ));
        }
        for label in settings
            .config
            .iter()
            .filter(|c| !c.is_outdated())
            .flat_map(FlowConfig::rules_without_volume)
        {
            problems.push(format!(
                "「{label}」: 保存した決まりの表が古く、1 人の量を減らす分け方・まとめ方が効いていません（決まりの表に新しい欄を足して保存し直すと直ります）"
            ));
        }
        for label in settings
            .config
            .iter()
            .filter(|c| !c.is_outdated())
            .flat_map(FlowConfig::rules_without_redo)
        {
            problems.push(format!(
                "「{label}」: 保存した決まりの表が古く、「済み」を押すと、動いていなくても出直しません（決まりの表の「済み」の欄を直して保存し直すと直ります）"
            ));
        }
        for label in settings
            .config
            .iter()
            .filter(|c| !c.is_outdated())
            .flat_map(FlowConfig::rules_without_winback_clear)
        {
            problems.push(format!(
                "「{label}」: 保存した決まりの表に「再契約の先」の決まりで外す新しい条件が無いので、架電禁止・契約が続いている会社も出しています（決まりの表に条件を足して保存し直すと直ります）"
            ));
        }
        for label in settings
            .config
            .iter()
            .filter(|c| !c.is_outdated())
            .flat_map(FlowConfig::rules_without_no_call_clear)
        {
            problems.push(format!(
                "「{label}」: 保存した決まりの表に架電禁止の会社を外す新しい条件が無いので、架電禁止の会社も出しています（決まりの表に条件を足して保存し直すと直ります）"
            ));
        }
        for label in settings
            .config
            .iter()
            .filter(|c| !c.is_outdated())
            .flat_map(FlowConfig::rules_without_cancel_hold)
        {
            problems.push(format!(
                "「{label}」: 保存した決まりの表が古く、キャンセルの相談が入っている取引にも出しています（決まりの表に新しい欄を足して保存し直すと直ります）"
            ));
        }
        if settings.roles_unreadable {
            problems.push(
                "確かめた役割（担当の対応表）が読めないので、決まりの表の役割を使っています"
                    .to_string(),
            );
        }
        let mut cfg = Self::effective(&settings);
        if self.practice {
            // 動かし始める日より前の分を畳まず、取引の無い行 (暦) は出さない
            cfg.go_live_date = None;
            cfg.rules.retain(|r| r.kind != RuleKind::Calendar);
        }
        let cfg = cfg;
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
        // 項目の名前 (定義と同じ 6 時間おき)。読めなければ、項目があるかを確かめずに読む
        if inner
            .properties
            .as_ref()
            .is_none_or(|(at, _)| age(now, *at) >= PIPELINES_TTL)
        {
            match read::read_properties(client, &mut stats).await {
                Ok(p) => inner.properties = Some((now, p)),
                Err(e) => {
                    tracing::warn!(
                        error_kind = e.error_kind(),
                        "flow: 項目の一覧を読めませんでした"
                    );
                    if inner.properties.is_none() {
                        problems.push(
                            "HubSpot の項目の一覧を読めないため、決まりが使う項目があるかを確かめずに読んでいます"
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
        // 使う項目が HubSpot に無い決まりだけを止める (無い項目を検索に入れると、検索ごと断られる)
        let rules = match &inner.properties {
            Some((_, props)) => {
                let (r, p) = check_properties(rules, props);
                problems.extend(p);
                r
            }
            None => rules,
        };
        let dirty = std::mem::take(&mut inner.dirty);
        let cadence = Duration::from_secs(cfg.cadence_minutes as u64 * 60);

        // 間隔の長い決まり (60 分おきなど) は、初めて読むときに周回 1 つ分ずつずらし、同じ周回に重ねない
        let mut phase: HashMap<String, Duration> = HashMap::new();
        {
            let mut slow: Vec<&ResolvedRule> = rules
                .iter()
                .filter(|r| {
                    reads_records(r)
                        && r.rule
                            .refresh_minutes
                            .is_some_and(|m| m > cfg.cadence_minutes)
                })
                .collect();
            slow.sort_by(|a, b| a.rule.id.cmp(&b.rule.id));
            for (i, r) in slow.iter().enumerate() {
                let every = r.rule.refresh_minutes.unwrap_or(cfg.cadence_minutes) as u64;
                let steps = (every / cfg.cadence_minutes.max(1) as u64).max(1);
                let off = (i as u64 % steps) * cfg.cadence_minutes as u64;
                phase.insert(r.rule.id.clone(), Duration::from_secs(off * 60));
            }
        }

        // 決まりごとに読み直す
        let mtg_dates = self.mtg_dates();
        if let Some(p) = &pipelines {
            let every_of = |rule: &ResolvedRule| {
                rule.rule
                    .refresh_minutes
                    .map(|m| Duration::from_secs(m as u64 * 60))
                    .unwrap_or(cadence)
            };
            // 周回の間隔ちょうどで読み直せるよう、少し手前で期限にする。
            // `read_daily_at` の決まりは 1 日 1 回、その時刻を過ぎた最初の周回で読む
            let due_now: Vec<&ResolvedRule> = rules
                .iter()
                .filter(|r| reads_records(r))
                .filter(|rule| {
                    dirty
                        || inner.records.get(&rule.rule.id).is_none_or(|r| {
                            match rule.rule.daily_read_time() {
                                Some(t) => daily_read_due(r.at, now, t),
                                None => age(now, r.at) + Duration::from_secs(30) >= every_of(rule),
                            }
                        })
                })
                .collect();
            // 同じ条件の検索は、この周回で 1 回だけ読む
            let mut shared =
                read::SharedReads::new(due_now.iter().copied(), p, today, &cal, cfg.lookback_days);
            let due_ids: HashSet<&str> = due_now.iter().map(|r| r.rule.id.as_str()).collect();
            // 1 周の Search を目安の上限 (CYCLE_SEARCH_BUDGET) に収める (D198 の 6)。
            // 周回ごとに読む決まりを先に読み、間隔の長い決まり (急がない読み取り) は後に、長く待っている順に読む。
            // 起動した直後と、決まりの表を保存した後の周回は全部読む (as_of を早く出す・古い読み取りで判定しない)。
            // ほかの周回は、前に読んだときの回数を足すと上限を超える決まりを次の周回に回す。
            // ただし、いちばん長く待っている 1 つは上限を超えても読む (1 周に 1 つまで。回すだけで読まれない決まりを作らない)
            let slow = |r: &ResolvedRule| {
                r.rule.daily_read_time().is_some()
                    || r.rule
                        .refresh_minutes
                        .is_some_and(|m| m > cfg.cadence_minutes)
            };
            let full = inner.records.is_empty() || dirty;
            // 待っている長さ (一度も読んでいなければいちばん長い)
            let waited = |r: &ResolvedRule| {
                inner
                    .records
                    .get(&r.rule.id)
                    .map_or(Duration::MAX, |x| age(now, x.at))
            };
            let mut order: Vec<&ResolvedRule> = rules.iter().filter(|r| reads_records(r)).collect();
            order.sort_by_key(|r| {
                let later = due_ids.contains(r.rule.id.as_str()) && slow(r);
                (
                    later,
                    std::cmp::Reverse(if later { waited(r) } else { Duration::ZERO }),
                )
            });
            let mut used = 0u32;
            let mut forced = false;
            for rule in order {
                let mut deferred = false;
                if due_ids.contains(rule.rule.id.as_str()) && slow(rule) {
                    let est = inner.records.get(&rule.rule.id).map_or_else(
                        || {
                            read::plan(rule, p, today, &cal, cfg.lookback_days, false)
                                .map_or(1, |x| x.searches.len() as u32)
                        },
                        |r| r.searches.max(1),
                    );
                    if !full && used > 0 && used + est > CYCLE_SEARCH_BUDGET {
                        if forced {
                            tracing::info!(rule = %rule.rule.id, used, est, "flow: 急がない読み取りを次の周回に回します");
                            if !inner.records.contains_key(&rule.rule.id) {
                                // 「0 件」と読ませないよう、まだ読んでいないと書く (as_of は出す)
                                inner.attempted.insert(rule.rule.id.clone());
                                problems.push(format!("「{}」: {DEFERRED_NOTE}", rule.rule.label));
                            }
                            deferred = true;
                        } else {
                            tracing::info!(rule = %rule.rule.id, used, est, "flow: いちばん長く待っている決まりを、上限を超えて読みます");
                            forced = true;
                        }
                    }
                }
                let before = stats.searches - stats.range_searches;
                if !due_ids.contains(rule.rule.id.as_str()) || deferred {
                    // 架電禁止の会社でないかの確かめが残っている決まりは、検索を読み直さず、
                    // 覚えている記録で続きを確かめる (D152。HubSpot の Search は増えない)。
                    // 期限の近い答えも確かめ直す (1 日 1 回しか読まない決まりで、答えがまとめて切れて件数が減らないように)
                    let old = |r: &FlowRecord| {
                        (r.props.get(super::detect::WINBACK_CHECKED_AT))
                            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                            .is_some_and(|t| age(now, t) >= WINBACK_REFRESH_AFTER)
                    };
                    let left = (inner.records.get(&rule.rule.id))
                        .filter(|o| {
                            o.winback.pending + o.winback.unread > 0 || o.records.iter().any(old)
                        })
                        .map(|o| o.records.clone());
                    if let (true, Some(old)) = (rule.rule.checks_no_call(), left) {
                        let mut recs = (*old).clone();
                        let mut s = ReadStats::default();
                        let wb = apply_winback(
                            client,
                            rule,
                            &mut recs,
                            Some(old.as_slice()),
                            now,
                            today,
                            &cal,
                            &cfg.no_call_stages,
                            cfg.lookback_days,
                            WINBACK_CHECKS_PER_CYCLE,
                            &mut s,
                        )
                        .await;
                        if let Some(e) = inner.records.get_mut(&rule.rule.id) {
                            e.records = Arc::new(recs);
                            e.winback = wb;
                        }
                        stats.add(s);
                    }
                    continue;
                }
                let every = every_of(rule);
                let mut s = ReadStats::default();
                match read::read_rule_shared(
                    client,
                    rule,
                    p,
                    today,
                    &cal,
                    cfg.lookback_days,
                    &mut shared,
                    &mut s,
                )
                .await
                {
                    Ok(mut r) => {
                        // 同じ会社の取引を確かめられなかった取引は、前に確かめた結果を使う。無ければ外して数え、
                        // 次の周回で読み直す (確かめていない結果を覚えに入れない。D136)
                        let prev = inner.records.get(&rule.rule.id).map(|p| p.records.clone());
                        let prev = prev.as_deref().map(Vec::as_slice);
                        let (unverified, carried) = carry_company_checks(&mut r.records, prev, now);
                        // 求人の公開の状態を読めなかった取引は、前に読めた状態を使う (D133)
                        if rule.rule.live_listing.is_some() {
                            carry_listing_states(&mut r.records, prev);
                        }
                        // MTG が済んだかを、MTG の記録で見る (D154。読めなければ今の形のまま)
                        if rule.rule.mtg_held.is_some()
                            || matches!(
                                rule.rule.date,
                                Some(super::rules::DateSource::LastMtg { .. })
                            )
                        {
                            if let Some(last) = &mtg_dates {
                                super::detect::mark_mtg_held(rule, &mut r.records, last, &cal);
                            }
                        }
                        // 「再契約の先」の一覧と同じ決まりで外す (D150)。前の答えを 24 時間使い、1 周の上限まで確かめる
                        let wb = if rule.rule.checks_no_call() {
                            apply_winback(
                                client,
                                rule,
                                &mut r.records,
                                prev,
                                now,
                                today,
                                &cal,
                                &cfg.no_call_stages,
                                cfg.lookback_days,
                                WINBACK_CHECKS_PER_CYCLE,
                                &mut s,
                            )
                            .await
                        } else {
                            WinbackCounts::default()
                        };
                        if unverified > 0 {
                            r.problems.push(format!(
                                "「{}」: 同じ会社の取引を{NOT_VERIFIED}が {unverified} 件あります（やることには出していません。次の周回で確かめます）",
                                rule.rule.label
                            ));
                        }
                        if carried > 0 {
                            r.problems.push(format!(
                                "「{}」: {CARRIED_NOTE} {carried} 件",
                                rule.rule.label
                            ));
                        }
                        // 初めて読んだときだけ、読んだ時刻をずらして覚える (次に読む周回が決まりごとに分かれる)
                        let at = match (
                            inner.records.contains_key(&rule.rule.id),
                            phase.get(&rule.rule.id),
                        ) {
                            (false, Some(off)) => {
                                now - chrono::Duration::from_std(*off).unwrap_or_default()
                            }
                            _ => now,
                        };
                        // 同じ会社の取引を確かめられなかった取引があれば、間隔の長い決まりでも次の周回で読み直す。
                        // 架電禁止の確かめの残り (pending・unread) は、読み直さずに覚えている記録で続ける (D152)
                        let at = if unverified > 0 {
                            now - chrono::Duration::from_std(every).unwrap_or_default()
                        } else {
                            at
                        };
                        inner.records.insert(
                            rule.rule.id.clone(),
                            RuleRecords {
                                at,
                                read: now,
                                records: Arc::new(r.records),
                                truncated: r.truncated,
                                problems: r.problems,
                                winback: wb,
                                searches: s.searches,
                            },
                        );
                    }
                    Err(e) => {
                        failed = true;
                        inner.attempted.insert(rule.rule.id.clone());
                        tracing::warn!(rule = %rule.rule.id, error_kind = e.error_kind(), "flow: 決まりの読み取りに失敗しました");
                        problems.push(match inner.records.get(&rule.rule.id) {
                            Some(_) => format!(
                                "「{}」: HubSpot を読めなかったので、前に読めた結果を出しています",
                                rule.rule.label
                            ),
                            None => {
                                format!("「{}」: HubSpot を読めず、{NEVER_JUDGED}", rule.rule.label)
                            }
                        });
                    }
                }
                stats.add(s);
                used += (stats.searches - stats.range_searches).saturating_sub(before);
            }
            // 読んでから決めた間隔の 2 倍を過ぎた決まりは、いつ読んだ内容かを注意に出す (読み直しを後に回し続けたとき)
            for rule in rules.iter().filter(|r| reads_records(r)) {
                let Some(r) = inner.records.get(&rule.rule.id) else {
                    continue;
                };
                let every = match rule.rule.daily_read_time() {
                    Some(_) => Duration::from_secs(24 * 3600),
                    None => every_of(rule),
                };
                if age(now, r.read) > every * 2 {
                    problems.push(format!(
                        "「{}」: {} に読んだ内容です（{STALE_NOTE}）",
                        rule.rule.label,
                        r.read.with_timezone(&jst()).format("%-m/%-d %H:%M")
                    ));
                }
            }
            // 範囲より前の件数 (決まりごとに 6 時間おき。1 周に数えるのは RANGE_PER_CYCLE まで)
            if dirty {
                inner.range.clear();
                inner.old.clear();
            }
            let mut stale_range: Vec<&ResolvedRule> = rules
                .iter()
                .filter(|r| !covered_by_other(&rules, r))
                .filter(|r| r.rule.count_old || counts_out_of_range(r))
                // 10 年前まで見ている決まりは、その前を数えても出てこない
                .filter(|r| r.rule.lookback_days.unwrap_or(0) < super::rules::WHOLE_DAYS)
                .filter(|r| {
                    let at = if r.rule.count_old {
                        inner.old.get(&r.rule.id).map(|(_, at)| *at)
                    } else {
                        inner.range.get(&r.rule.id).map(|(_, at)| *at)
                    };
                    at.is_none_or(|at| age(now, at) >= RANGE_TTL)
                })
                .collect();
            // 古い分を件数だけで出す決まり (J21) を先に数える
            stale_range.sort_by_key(|r| r.rule.old_as_count.is_none());
            stale_range.truncate(RANGE_PER_CYCLE);
            // 普段の枠とは別の、1 周 RANGE_SEARCH_BUDGET 回の枠で数える (足りなければ次の周回で)
            let mut range_used = 0u32;
            for rule in stale_range {
                let need = read::plan(rule, p, today, &cal, cfg.lookback_days, true)
                    .map_or(0, |x| x.searches.len()) as u32;
                if range_used + need > RANGE_SEARCH_BUDGET {
                    break;
                }
                let left = RANGE_SEARCH_BUDGET - range_used;
                let mut s = ReadStats::default();
                let days = cfg.lookback_days;
                // 条件も見て数える決まりは、記録を読んでおき、件数は判定で数える
                let counted = if rule.rule.count_old {
                    read::read_out_of_range(client, rule, p, today, &cal, days, left, &mut s)
                        .await
                        .map(|(r, cut)| {
                            // ほかの決まりが枠を使った残りで足りなければ、次の周回で読み直す
                            if !cut || range_used == 0 {
                                inner.old.insert(rule.rule.id.clone(), (r, now));
                                if cut {
                                    inner.old_cut.insert(rule.rule.id.clone());
                                } else {
                                    inner.old_cut.remove(&rule.rule.id);
                                }
                            }
                            None
                        })
                } else {
                    read::count_out_of_range(client, rule, p, today, &cal, days, &mut s).await
                };
                match counted {
                    Ok(Some(n)) => {
                        inner.range.insert(rule.rule.id.clone(), (n, now));
                    }
                    Ok(None) => {
                        inner.range.remove(&rule.rule.id);
                    }
                    // 数えられなければ前の値を残し、次の周回で数え直す。混んでいる (429) ときは、この周回の残りも数えない
                    Err(e) => {
                        tracing::warn!(rule = %rule.rule.id, error_kind = e.error_kind(), "flow: 範囲より前の件数を数えられませんでした");
                        if matches!(e, HubSpotError::RateLimited | HubSpotError::Busy) {
                            s.range_searches = s.searches;
                            stats.add(s);
                            break;
                        }
                    }
                }
                range_used += s.searches;
                s.range_searches = s.searches;
                stats.add(s);
            }
        }

        // 入金が済んだかは、HubSpot の債権管理を正にする (D196)
        let label_of = |s: RecordSource| {
            (rules.iter().find(|r| r.rule.source == Some(s))).map(|r| r.rule.label.clone())
        };
        let (overdue_label, waiting_label) = (
            label_of(RecordSource::OverduePayments),
            label_of(RecordSource::WaitingReceivables),
        );
        let mut by_hubspot = false;
        if overdue_label.is_some() || waiting_label.is_some() {
            let mut s = ReadStats::default();
            let got = (inner.receivables)
                .refresh(client, pipelines.as_ref(), now, dirty, &mut s)
                .await;
            stats.add(s);
            let at = inner.receivables.usable(now).map(|(at, _)| *at);
            by_hubspot = at.is_some();
            if let Err((why, unread)) = got {
                failed |= unread;
                for (label, rest) in [
                    (&overdue_label, "経理のシートと人の印の分だけを出しています"),
                    (&waiting_label, "この決まりのやることは出していません"),
                ] {
                    let Some(label) = label else { continue };
                    let after = match at {
                        Some(at) => {
                            format!("{}に読めた内容で出しています", at.format("%m/%d %H:%M"))
                        }
                        None => rest.to_string(),
                    };
                    problems.push(format!("「{label}」: {why}（{after}）"));
                }
            }
        }

        // HR_HR の中の計算から受け取る決まり。読めなかった周回は、前に受け取った分を FED_KEEP まで使う
        let mut fed = self
            .fed
            .lock()
            .map(|mut m| std::mem::take(&mut *m))
            .unwrap_or_default();
        if self.practice {
            // 本物の記録から作る計算は受け取らない。「まだ確かめていない」ではなく、無いものとする
            let sources = rules.iter().filter_map(|r| r.rule.source);
            fed = sources.map(|s| (s, Ok((vec![], vec![])))).collect();
        }
        for rule in &rules {
            let Some(source) = rule.rule.source else {
                continue;
            };
            // 債権管理から作る決まり (下の「入金の行」で入れる)・キャンセルの相談から作る決まり (下で入れる) と、
            // 周回のあとで読む決まり (再架電日)
            if source == RecordSource::WaitingReceivables
                || source.is_recall()
                || source.is_cancel()
            {
                continue;
            }
            // 「済み」の後に出す決まり (J13c) の担当にも、計算の注意を見せる。注意は決まりの名前で担当を決めるので、名前ごとに書く
            let next: Vec<&str> = (rules.iter())
                .filter(|r| r.rule.after_done.as_ref() == Some(&rule.rule.id))
                .map(|r| r.rule.label.as_str())
                .collect();
            match fed.remove(&source) {
                Some(Ok((records, notes))) => {
                    inner.records.insert(
                        rule.rule.id.clone(),
                        RuleRecords {
                            at: now,
                            read: now,
                            records: Arc::new(records),
                            truncated: false,
                            problems: notes
                                .into_iter()
                                .flat_map(|n| {
                                    (std::iter::once(rule.rule.label.as_str()))
                                        .chain(next.iter().copied())
                                        .map(|l| format!("「{l}」: {n}"))
                                        .collect::<Vec<_>>()
                                })
                                .collect(),
                            winback: WinbackCounts::default(),
                            searches: 0,
                        },
                    );
                }
                other => {
                    let why = match other {
                        Some(Err(why)) => why,
                        _ => "まだ確かめていません".to_string(),
                    };
                    let old = inner.records.get(&rule.rule.id).map(|r| r.at);
                    if old.is_some_and(|at| age(now, at) >= FED_KEEP) {
                        inner.records.remove(&rule.rule.id);
                    }
                    // 入金の行は債権管理から出せているので、経理のシートが無いことは知らせない
                    if source == RecordSource::OverduePayments && by_hubspot {
                        continue;
                    }
                    let after = match inner.records.get(&rule.rule.id) {
                        Some(r) => {
                            format!("{}に確かめた結果を出しています", r.at.format("%m/%d %H:%M"))
                        }
                        // 鍵・シートが無くても、人の印の分は出す (D184・D185)
                        None if super::hand::takes_marks(rule.rule.source) => {
                            "人が印を入れた分だけを出しています".to_string()
                        }
                        None => "この決まりのやることは出していません".to_string(),
                    };
                    problems.extend(next.iter().map(|l| {
                        format!("「{l}」: {why}（新しく返ってきた申込書の分は、まだ出ていないことがあります）")
                    }));
                    problems.push(format!("「{}」: {why}（{after}）", rule.rule.label));
                }
            }
        }

        // HR_HR 側の記録 (使う決まりがあるときだけ、周回ごとに 1 回)
        let mut old_records = false;
        // 記録を判定に使う決まりがあれば、読めないことを「失敗」にする。
        // 記録が入った取引を外すだけの決まり (`hide_when_recorded`) は、読めなければ外さずに出すので失敗にしない
        let marks = |r: &ResolvedRule| super::hand::takes_marks(r.rule.source);
        let need_records = rules.iter().any(|r| r.uses_records());
        let cancel_rule = |r: &ResolvedRule| {
            r.rule.hold_on_cancel || r.rule.source.is_some_and(|s| s.is_cancel())
        };
        let use_cancel = rules.iter().any(cancel_rule);
        if need_records
            || use_cancel
            || (rules.iter())
                .any(|r| r.rule.hide_when_recorded.is_some() || r.shows_after_check() || marks(r))
        {
            match audit {
                Some(a) => match records::all(a).await {
                    Ok(mut v) => {
                        v.retain(|r| client.sees_deal(&r.deal_id));
                        inner.own_records = Some(v)
                    }
                    Err(_) => {
                        failed |= need_records;
                        old_records = need_records;
                        tracing::warn!("flow: HR_HR 側の記録を読めませんでした");
                    }
                },
                None => {
                    failed |= need_records;
                    old_records = need_records;
                }
            }
            if rules.iter().any(|r| r.uses_listing_records()) {
                let own = inner.own_records.clone().unwrap_or_default();
                let now_in: Vec<Arc<Vec<_>>> = rules
                    .iter()
                    .filter(|r| r.uses_listing_records() || r.shows_after_check())
                    .filter_map(|r| inner.records.get(&r.rule.id))
                    .map(|r| r.records.clone())
                    .collect();
                let deals: HashSet<&str> = now_in
                    .iter()
                    .flat_map(|r| r.iter().map(|x| x.id.as_str()))
                    .collect();
                let froms = (now_in.iter())
                    .flat_map(|r| r.iter())
                    .map(|x| (x.id.clone(), read::checked_from(x, today)))
                    .collect();
                let mut s = ReadStats::default();
                match read::complete_listing_records(
                    client,
                    &records::listings_with_records(&own, &deals),
                    &froms,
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
            if inner.own_records.is_none()
                && rules
                    .iter()
                    .any(|r| marks(r) || r.uses_records() && !r.judges_without_records())
            {
                problems.push(
                    "HR_HR 側の記録（初回 MTG の予定日など）を読めないため、それを使う決まりを判定できません"
                        .to_string(),
                );
            }
        }

        // 前の契約の「送った」・締結を見分けるため、最後に成約・納品管理へ入った日時を読む (D182)。
        // その記録か印のある取引だけを、今のステージに入ってから 1 回だけ読む (Search は使わない)
        // 「済み」の印は、この周回を通して同じものを使う
        let mut done = self.done_set();
        let closed: HashMap<String, DateTime<FixedOffset>> = {
            let sent = (inner.own_records.iter().flatten())
                .filter(|v| records::renews_at_close(&v.kind))
                .map(|v| v.deal_id.clone());
            let mut with: HashSet<String> = sent.collect();
            let mut now_in: HashMap<String, Option<DateTime<FixedOffset>>> = HashMap::new();
            for rule in rules.iter().filter(|r| r.follows_contract_close()) {
                for other in [&rule.rule.after_done, &rule.rule.unless_rule]
                    .into_iter()
                    .flatten()
                {
                    with.extend(super::detect::done_marks(&done, other, |_| None).into_keys());
                }
                let old = inner.old.get(&rule.rule.id);
                for r in (inner.records.get(&rule.rule.id).iter())
                    .flat_map(|r| r.records.iter())
                    .chain(old.into_iter().flat_map(|(r, _)| r))
                {
                    now_in.insert(r.id.clone(), super::detect::current_stage_entered(r));
                }
            }
            let orders: Vec<&str> = (rules.iter())
                .filter(|r| r.rule.source == Some(RecordSource::OrderReturned))
                .map(|r| r.rule.id.as_str())
                .collect();
            for id in &orders {
                let list = inner.records.get(*id).into_iter();
                with.extend(list.flat_map(|r| r.records.iter()).map(|r| r.id.clone()));
            }
            now_in.retain(|id, _| with.contains(id));
            inner.closed.retain(|id, _| now_in.contains_key(id));
            let ids: Vec<String> = (now_in.iter())
                .filter(|(id, at)| inner.closed.get(*id).is_none_or(|c| c.entered != **at))
                .map(|(id, _)| id.clone())
                .collect();
            if !ids.is_empty() {
                let mut s = ReadStats::default();
                match read::contract_closed_at(client, &ids, &mut s).await {
                    Ok(found) => inner.closed.extend(found.into_iter().map(|(id, closed)| {
                        let entered = now_in.get(&id).copied().flatten();
                        (id, Closed { entered, closed })
                    })),
                    Err(e) => {
                        failed = true;
                        tracing::warn!(
                            error_kind = e.error_kind(),
                            "flow: 成約・納品管理へ入った日を読めませんでした"
                        );
                        problems.push("取引の前の契約があるかを読めなかったので、前の契約で送った申込書を今のものとして扱っていることがあります。次の周回で確かめます".to_string());
                    }
                }
                stats.add(s);
            }
            // 計算から受け取った申込書も、締結が最後の成約・納品管理より前なら前の契約のもの (印と同じ見方)。
            // 残すと、確かめる行も送る行も出ない取引ができる
            let closed: HashMap<String, DateTime<FixedOffset>> = (inner.closed.iter())
                .filter_map(|(id, c)| Some((id.clone(), c.closed?)))
                .collect();
            for id in orders {
                if let Some(list) = inner.records.get_mut(id) {
                    Arc::make_mut(&mut list.records).retain(|r| {
                        let signed = r
                            .prop(RecordSource::OrderReturned.start_property())
                            .and_then(super::detect::parse_hubspot_time);
                        !matches!((signed, closed.get(&r.id)), (Some(s), Some(c)) if s < *c)
                    });
                }
            }
            closed
        };

        // 人の印から作る行 (J13・J16e)。鍵・シートで読めた行と、1 つの取引に 1 つにする
        let mut merged: HashMap<String, Arc<Vec<FlowRecord>>> = HashMap::new();
        if let Some(own) = &inner.own_records.clone() {
            for rule in &rules {
                let id = &rule.rule.id;
                let fed = inner.records.get(id).map(|r| r.records.clone());
                match rule.rule.source {
                    Some(RecordSource::OrderReturned) => {
                        // A ヨミの取引は、申込書の行 (J10・J10c) がこの周回で読んだもの。新しく読んだ決まりを先に見る
                        let mut read: Vec<&RuleRecords> = (rules.iter())
                            .filter(|r| reads_records(r))
                            .filter_map(|r| inner.records.get(&r.rule.id))
                            .collect();
                        read.sort_by_key(|r| std::cmp::Reverse(r.at));
                        let hand = super::hand::returned(
                            own,
                            read.into_iter().flat_map(|r| r.records.iter()),
                            &closed,
                        );
                        // 返った日を取り消したら、それで済みにした印も使わない (「成約へ移す」を残さない)
                        let now_in: HashSet<&str> = hand.iter().map(|r| r.id.as_str()).collect();
                        done.retain(|k, _| {
                            super::detect::split_key(id, k).is_none_or(|(deal, _, suffix)| {
                                suffix != super::detect::BY_HAND || now_in.contains(deal)
                            })
                        });
                        let fed = fed.as_deref().map_or(&[][..], Vec::as_slice);
                        let list = super::hand::merge_returned(id, fed, hand, &done);
                        merged.insert(id.clone(), Arc::new(list));
                    }
                    Some(RecordSource::OverduePayments) => {
                        let ids = super::hand::not_paid(own);
                        let stages = pipelines.as_ref().and_then(super::hand::booked_stages);
                        let got = match (&stages, ids.is_empty()) {
                            (_, true) => Ok(Default::default()),
                            (None, _) => Err("計上のステージが見つかりません"),
                            (Some((done, mf)), _) => {
                                let settings = super::order::settings::billing_now(audit).await;
                                let mut s = ReadStats::default();
                                let r = super::hand::unpaid(
                                    client,
                                    &ids,
                                    (done, mf),
                                    &settings,
                                    &cal,
                                    today,
                                    &owners,
                                    &mut s,
                                )
                                .await;
                                stats.add(s);
                                r.map_err(|e| {
                                    tracing::warn!(
                                        error_kind = e.error_kind(),
                                        "flow: 印のある請求の取引を読めませんでした"
                                    );
                                    "HubSpot で計上の取引を読めませんでした"
                                })
                            }
                        };
                        match got {
                            Ok(v) => inner.unpaid = Some(v),
                            Err(why) => {
                                failed = true;
                                problems.push(format!(
                                    "「{}」: {why}。「まだ入っていない」の請求は、前に読めた内容で出しています",
                                    rule.rule.label
                                ));
                            }
                        }
                        let (hand, notes) = inner.unpaid.clone().unwrap_or_default();
                        problems.extend(
                            (notes.iter()).map(|n| format!("「{}」: {n}", rule.rule.label)),
                        );
                        let fed = fed.as_deref().map(Vec::as_slice);
                        let list = super::hand::merge_unpaid(fed, own, &hand);
                        merged.insert(id.clone(), Arc::new(list));
                    }
                    _ => {}
                }
            }
        }

        // 入金の行 (J16e・J16f) は、債権管理を読めていればそこから作る。シート・印の行は、債権の無い請求の分だけ残す
        let waiting_id = (rules.iter())
            .find(|r| r.rule.source == Some(RecordSource::WaitingReceivables))
            .map(|r| r.rule.id.clone());
        if let Some((read_at, read)) = inner.receivables.usable(now).cloned() {
            let own = inner.own_records.clone().unwrap_or_default();
            let mut s = ReadStats::default();
            let (marked, known) = (inner.receivables)
                .marked(client, pipelines.as_ref(), &own, &mut s)
                .await;
            stats.add(s);
            if let (false, Some(label)) = (known, &overdue_label) {
                failed = true;
                problems.push(format!(
                    "「{label}」: 印のある計上の取引に付いた債権を読めませんでした。同じ請求が、印の分と HubSpot の分の 2 行になっていることがあります"
                ));
            }
            let settings = super::order::settings::billing_now(audit).await;
            let around = super::receivables::Around {
                today,
                cal: &cal,
                settings: &settings,
                owners: &owners,
                own: &own,
                marked: &marked,
            };
            let (mut in_sheet, mut shown) = (HashSet::<String>::new(), HashSet::<String>::new());
            for rule in &rules {
                if rule.rule.source != Some(RecordSource::OverduePayments) {
                    continue;
                }
                let id = &rule.rule.id;
                in_sheet.extend(
                    (inner.records.get(id).iter())
                        .flat_map(|r| r.records.iter())
                        .map(|r| r.id.clone()),
                );
                let (mut list, notes) = super::receivables::unpaid_rows(&read, &around);
                shown.extend(list.iter().map(|r| r.id.clone()));
                problems.extend(
                    notes
                        .iter()
                        .map(|n| format!("「{}」: {n}", rule.rule.label)),
                );
                // 債権の無い計上の取引に「まだ入っていない」と入れた分
                let hand = inner.unpaid.as_ref().map(|(rows, _)| rows.clone());
                list.extend(
                    (hand.unwrap_or_default().into_iter())
                        .filter(|r| marked.get(&r.id).is_none_or(Vec::is_empty)),
                );
                merged.insert(id.clone(), Arc::new(list));
            }
            if let Some(id) = &waiting_id {
                let in_sheet: HashSet<&str> = in_sheet.iter().map(String::as_str).collect();
                let (list, notes) =
                    super::receivables::waiting_rows(&read, &in_sheet, &shown, &around);
                let label = waiting_label.clone().unwrap_or_default();
                inner.records.insert(
                    id.clone(),
                    RuleRecords {
                        at: read_at,
                        read: read_at,
                        records: Arc::new(list),
                        truncated: false,
                        problems: (notes.iter())
                            .map(|n| format!("「{label}」: {n}"))
                            .collect(),
                        winback: WinbackCounts::default(),
                        searches: 0,
                    },
                );
            }
        } else if let Some(id) = &waiting_id {
            inner.records.remove(id);
        }

        // キャンセルの相談のある取引 (D286)。相談があるときだけ、番号でまとめて読む (Search は使わない)
        let own = inner.own_records.clone().filter(|_| use_cancel);
        let cancel_ids = own
            .as_deref()
            .map(super::cancel::deal_ids)
            .unwrap_or_default();
        if use_cancel && own.is_none() {
            problems.push("キャンセルの相談の記録を読めないので、キャンセルの行は出していません。相談が入っている取引にも、ふだんの行が出ています".to_string());
        } else if !cancel_ids.is_empty() {
            let mut s = ReadStats::default();
            match super::cancel::read_deals(client, &cancel_ids, &mut s).await {
                Ok(v) => inner.cancel_deals = v,
                Err(e) => {
                    failed = true;
                    tracing::warn!(
                        error_kind = e.error_kind(),
                        "flow: キャンセルの相談のある取引を読めませんでした"
                    );
                    problems.push("キャンセルの相談のある取引を HubSpot で読めなかったので、前に読めた内容で出しています".to_string());
                }
            }
            stats.add(s);
        }
        // 計上のキャンセルの取引 (J15b が読んだもの)。動かし始める日より前に計上が済んだものは見ない
        let cancel_booked: Vec<FlowRecord> = (rules.iter())
            .filter(|r| use_cancel && r.rule.id == super::cancel::BOOKED_RULE)
            .filter_map(|r| inner.records.get(&r.rule.id))
            .flat_map(|r| r.records.iter())
            .filter(|r| super::cancel::still_open(r, cfg.go_live_date))
            .cloned()
            .collect();

        // 同じ会社の取引 (キャンセル・次の契約を見る決まりが、今読んでいる取引の分だけ)。
        // 決まりをまたいで 1 回にまとめ、COMPANY_DEALS_TTL おきに読み直す (Search は使わない)
        if rules.iter().any(|r| r.uses_company_deals())
            || !cancel_ids.is_empty()
            || !cancel_booked.is_empty()
        {
            let mut ids: Vec<String> = rules
                .iter()
                .filter(|r| r.uses_company_deals())
                .flat_map(|r| {
                    let old = inner.old.get(&r.rule.id);
                    (inner.records.get(&r.rule.id).into_iter())
                        .flat_map(|r| r.records.iter())
                        .chain(old.into_iter().flat_map(|(r, _)| r))
                })
                .map(|x| x.id.clone())
                .chain(cancel_ids.iter().cloned())
                .chain(cancel_booked.iter().map(|r| r.id.clone()))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            inner
                .company_deals
                .retain(|id, _| ids.binary_search(id).is_ok());
            ids.retain(|id| {
                inner
                    .company_deals
                    .get(id)
                    .is_none_or(|e| age(now, e.at) >= COMPANY_DEALS_TTL)
            });
            if !ids.is_empty() {
                let mut s = ReadStats::default();
                match read::company_deals(client, &ids, &mut s).await {
                    // 全部を確かめられた結果だけを「確かめた結果」として覚える。一部が返らなかった回の結果は、
                    // 返った取引だけで答えが決まるときにだけ使う (D136)
                    Ok(v) => {
                        for (id, d) in v {
                            let prev = inner.company_deals.remove(&id).and_then(|e| e.verified);
                            let verified = if d.unverified {
                                prev
                            } else {
                                Some((d.clone(), now))
                            };
                            // 一部が返らなかった取引は、次の周回で読み直す
                            let at = if d.unverified {
                                now - chrono::Duration::from_std(COMPANY_DEALS_TTL)
                                    .unwrap_or_default()
                            } else {
                                now
                            };
                            let e = CompanyEntry {
                                latest: d,
                                verified,
                                at,
                            };
                            inner.company_deals.insert(id, e);
                        }
                    }
                    Err(e) => {
                        failed = true;
                        tracing::warn!(
                            error_kind = e.error_kind(),
                            "flow: 同じ会社の取引を読めませんでした"
                        );
                        problems.push("同じ会社の取引を読めなかったので、前に確かめた結果で出しています。まだ確かめていない取引は出さず、次の周回で確かめます".to_string());
                    }
                }
                stats.add(s);
            }
        }

        // キャンセルの行と、止める行・J15b に添えるもの (D286)
        let mut cancel = super::cancel::Cancel::default();
        if let Some(own) = &own {
            let companies = |id: &str| {
                let e = inner.company_deals.get(id)?;
                if !e.latest.unverified {
                    return Some(&e.latest);
                }
                (e.verified.as_ref())
                    .filter(|(_, at)| age(now, *at) <= COMPANY_CARRY_LIMIT)
                    .map(|(d, _)| d)
            };
            let stages = super::cancel::Stages::of(pipelines.as_ref(), &rules);
            cancel = super::cancel::judge(
                own,
                &inner.cancel_deals,
                companies,
                &cancel_booked,
                &stages,
                &cal,
                today,
            );
            problems.append(&mut cancel.problems);
            if let Ok(mut m) = self.cancel_approved.write() {
                *m = cancel.approved.clone();
            }
        }
        for rule in &rules {
            let Some(source) = rule.rule.source.filter(|s| s.is_cancel()) else {
                continue;
            };
            inner.records.remove(&rule.rule.id);
            if own.is_some() {
                inner.records.insert(
                    rule.rule.id.clone(),
                    RuleRecords {
                        at: now,
                        read: now,
                        records: Arc::new(cancel.rows.remove(&source).unwrap_or_default()),
                        truncated: false,
                        problems: vec![],
                        winback: WinbackCounts::default(),
                        searches: 0,
                    },
                );
            }
        }

        // 再架電日が来た取引 (D247)
        failed |= inner.place_recall(&rules, pipelines.as_ref(), &owners, &cal, &cfg, now, dirty);

        // 担当ごとの件数 (J04)。記録を全部読むと多すぎるので、担当者 1 人ずつ Search の total で数える。
        // 担当者の人数だけ Search が要るので、数えるのは周回のあと (`count_owners`)。周回は前に数えた値を使う
        inner.owner_jobs.clear();
        if let Some(p) = &pipelines {
            if dirty {
                inner.owner_counts.clear();
                inner.owner_failed.clear();
            }
            for rule in rules.iter().filter(|r| {
                matches!(
                    r.rule.aggregate,
                    Some(Aggregate::Owner | Aggregate::CountTotal)
                )
            }) {
                // 全部で 1 行の件数は、担当者の代わりに 1 回だけ数える
                let whole = rule.rule.aggregate == Some(Aggregate::CountTotal);
                let prop = (rule.rule.aggregate_owner_property()).filter(|_| !whole);
                let Some(prop) = prop.or(whole.then_some("")).map(str::to_string) else {
                    continue;
                };
                let every = rule
                    .rule
                    .refresh_minutes
                    .map(|m| Duration::from_secs(m as u64 * 60))
                    .unwrap_or(cadence);
                let mut active: Vec<String> = owners
                    .iter()
                    .filter(|(_, o)| o.active)
                    .map(|(id, _)| id.clone())
                    .collect();
                active.sort();
                if whole {
                    active = vec![super::detect::TOTAL_KEY.to_string()];
                }
                let mut retired: Vec<String> = owners
                    .iter()
                    .filter(|(_, o)| !o.active)
                    .map(|(id, _)| id.clone())
                    .collect();
                retired.sort();
                // 担当が退職・空のときの宛先がある決まりは、その取引もまとめて数える (D193)。
                // 担当者の一覧をまだ一度も読めていない間は、だれが退職したか分からないので数えない (読めたらすぐ数える)
                let has_orphans = !whole
                    && rule
                        .rule
                        .assignee
                        .iter()
                        .any(|a| matches!(a, super::rules::Assignee::Instead(_)));
                let orphans = has_orphans && !owners.is_empty();
                let mut counts = inner.owner_counts.remove(&rule.rule.id).unwrap_or_default();
                counts.retain(|id, _| active.contains(id) || (orphans && id == ORPHANS));
                let orphan_key = ORPHANS.to_string();
                let mut todo: Vec<(Option<DateTime<FixedOffset>>, String)> = active
                    .iter()
                    .chain(orphans.then_some(&orphan_key))
                    .map(|id| (counts.get(id).map(|(_, at)| *at), id.clone()))
                    .filter(|(at, _)| {
                        at.is_none_or(|at| match rule.rule.daily_read_time() {
                            Some(t) => daily_read_due(at, now, t),
                            None => age(now, at) + Duration::from_secs(30) >= every,
                        })
                    })
                    .collect();
                // まだ数えていない人を先に、次に数えたのが古い人
                todo.sort();
                // 前に数えた件数のまま行が出ている分 (0 件の人は行が無いので入れない)
                let old_counts: Vec<String> = (todo.iter())
                    .filter(|(_, id)| {
                        let shown = |r: &FlowRecord| r.weight != Some(0);
                        counts.get(id).is_some_and(|(r, _)| r.iter().any(shown))
                    })
                    .map(|(_, id)| id.clone())
                    .collect();
                if todo.is_empty() {
                    // 数える人が残っていなければ、前の失敗も残っていない
                    inner.owner_failed.remove(&rule.rule.id);
                } else {
                    inner.owner_jobs.push(OwnerJob {
                        rule: rule.clone(),
                        property: prop,
                        pipelines: p.clone(),
                        cal: cal.clone(),
                        today,
                        lookback: cfg.lookback_days,
                        split: super::detect::carry_split_day(rule, cfg.go_live_date, &cal),
                        todo: todo.into_iter().map(|(_, id)| id).collect(),
                        retired,
                    });
                }
                let mut rp = Vec::new();
                // 前の数え直しが時間の上限で切れた: まだ数え直していない分は、前に数えた件数のまま (D273 のレビュー)
                if inner.owner_left.contains_key(&rule.rule.id)
                    && !inner.owner_failed.contains(&rule.rule.id)
                {
                    rp.extend(old_counts_note(&rule.rule.label, &old_counts));
                }
                if inner.owner_failed.contains(&rule.rule.id) {
                    failed = true;
                    rp.push(format!(
                        "「{}」: HubSpot を読めなかったので、数えられた分だけを出しています（前に数えた件数を含みます）",
                        rule.rule.label
                    ));
                }
                if has_orphans && !counts.contains_key(ORPHANS) {
                    rp.push(format!(
                        "「{}」: 退職した人の名前のまま・担当が空の取引は{NOT_COUNTED}（{}）",
                        rule.rule.label,
                        if orphans {
                            "これから数え、次の周回で出します"
                        } else {
                            "担当者の一覧を読めたら数えます"
                        }
                    ));
                }
                let missing = active.iter().filter(|id| !counts.contains_key(*id)).count();
                if missing > 0 {
                    rp.push(if whole {
                        format!(
                            "「{}」: 件数は{NOT_COUNTED}（これから数え、次の周回で出します）",
                            rule.rule.label
                        )
                    } else {
                        format!(
                            "「{}」: 担当者 {} 人のうち {missing} 人は{NOT_COUNTED}（これから数え、次の周回で出します）",
                            rule.rule.label,
                            active.len()
                        )
                    });
                    // この件数から預かりの人を見つける決まり (J03) も、まだ全部は分からない
                    let from_this = |r: &&ResolvedRule| {
                        r.rule
                            .holding
                            .as_ref()
                            .is_some_and(|h| h.from == rule.rule.id)
                    };
                    rp.extend(rules.iter().filter(from_this).map(|r| {
                        format!(
                            "「{}」: 元になる件数を、担当者 {missing} 人は{NOT_COUNTED}（配る前の預かりが抜けていることがあります。次の周回で出します）",
                            r.rule.label
                        )
                    }));
                }
                let records: Vec<FlowRecord> = counts
                    .values()
                    .flat_map(|(r, _)| r.iter().cloned())
                    .collect();
                inner.owner_counts.insert(rule.rule.id.clone(), counts);
                inner.records.insert(
                    rule.rule.id.clone(),
                    RuleRecords {
                        at: now,
                        read: now,
                        records: Arc::new(records),
                        truncated: false,
                        problems: rp,
                        winback: WinbackCounts::default(),
                        searches: 0,
                    },
                );
            }
        }

        // 判定 (全部の決まりを、最後に読めた記録で)
        // 「済み」の行もここでは作り、一覧に残しておく。出すときに外す ([`FlowState::response`])。
        // 「済み」を戻したときに、次の周回を待たずに行が戻る
        let no_done = HashSet::new();
        let empty = Arc::new(Vec::new());
        let ctx = DetectCtx {
            now,
            cal: &cal,
            roles: &cfg.roles,
            role_candidates: &cfg.role_candidates,
            owners: &owners,
            fallback_email: &fallback_email(&cfg),
            portal_id,
            done: &no_done,
            marked: &done,
            default_lookback_days: cfg.lookback_days,
            go_live: cfg.go_live_date,
        };
        let mut tasks = Vec::new();
        let mut redo: HashMap<String, DateTime<FixedOffset>> = HashMap::new();
        let mut deal_owners: HashMap<String, String> = HashMap::new();
        let mut entered: HashMap<String, records::ContractFrom> = HashMap::new();
        let closed_at = |deal: &str| closed.get(deal).copied();
        // ユニット長ごとの行に使う、確かめた所属 (読んである設定から作る)
        let units = super::units::from_settings(&settings, &owners);
        let mut lists = HashMap::new();
        for rule in &rules {
            let rec = inner.records.get(&rule.rule.id);
            let by_hand = merged.get(&rule.rule.id);
            let mut records = by_hand
                .or(rec.map(|r| &r.records))
                .unwrap_or(&empty)
                .clone();
            if let Some((old, _)) = inner.old.get(&rule.rule.id).filter(|(r, _)| !r.is_empty()) {
                Arc::make_mut(&mut records).extend(old.iter().cloned());
            }
            // 練習の取引は本物の一覧に出さない (読んだ後に練習の一覧へ足した分・計算から受け取った分も)
            if records.iter().any(|r| client.hides_deal(&r.id, &r.title)) {
                Arc::make_mut(&mut records).retain(|r| !client.hides_deal(&r.id, &r.title));
            }
            // キャンセルの相談が入っている取引には出さない (D286)
            if rule.rule.hold_on_cancel && records.iter().any(|r| cancel.hold.contains(&r.id)) {
                Arc::make_mut(&mut records).retain(|r| !cancel.hold.contains(&r.id));
            }
            // 「閉じない」と入れた契約と、続きの契約が計上にある契約は、計上のキャンセルを理由に外さない
            if records.iter().any(|r| cancel.kept.contains(&r.id)) {
                for r in Arc::make_mut(&mut records).iter_mut() {
                    if cancel.kept.contains(&r.id) {
                        r.props
                            .insert(super::detect::CONTRACT_KEPT.into(), "yes".into());
                    }
                }
            }
            if records.iter().any(|r| cancel.ends.contains_key(&r.id)) {
                super::cancel::add_ends(Arc::make_mut(&mut records).as_mut_slice(), &cancel);
            }
            for r in Arc::make_mut(&mut records).iter_mut() {
                if let Some(at) = closed_at(&r.id) {
                    r.props
                        .insert(super::detect::CONTRACT_CLOSED_AT.into(), at.to_rfc3339());
                }
            }
            // 元の行が「済み」の取引だけに出す決まり (D170)
            if let Some(other) = &rule.rule.after_done {
                let marks = super::detect::done_marks(ctx.marked, other, closed_at);
                super::detect::keep_after_done(Arc::make_mut(&mut records), &marks);
            }
            // ほかの決まりに記録がある取引には出さない決まり (予定日の分かる取引は J22d だけに出す)。
            // その取引のことだと言い切れない記録では外さない
            let other = (rule.rule.unless_rule.as_ref())
                .filter(|id| rules.iter().any(|r| r.rule.id == **id));
            if let Some(id) = other {
                let there: HashSet<&str> = (merged
                    .get(id)
                    .or(inner.records.get(id).map(|r| &r.records))
                    .into_iter())
                .flat_map(|list| list.iter())
                .filter(|r| r.prop(super::detect::UNSURE).is_none())
                .map(|r| r.id.as_str())
                .collect();
                // 計算は最近の締結しか読まない。済みにした分は、その後も出さないままにする (D182)
                let marks = super::detect::done_marks(ctx.marked, id, closed_at);
                Arc::make_mut(&mut records).retain(|r| {
                    !there.contains(r.id.as_str()) && !marks.get(&r.id).is_some_and(|m| m.sure)
                });
            }
            if rule.uses_records() || rule.rule.hide_when_recorded.is_some() {
                for r in records.iter() {
                    let from = records::ContractFrom::of(r);
                    if from.entered.is_some() {
                        entered.insert(r.id.clone(), from);
                    }
                }
            }
            // 記録が入った取引には出さない決まり: 記録を読めたときだけ付け、判定が外す (読めなければ付かないので出す)
            // 掲載前の確認がそろったかで形を変える決まりも同じ
            if (rule.rule.hide_when_recorded.is_some() || rule.shows_after_check())
                && !rule.uses_records()
            {
                if let Some(own) = &inner.own_records {
                    records::attach(
                        Arc::make_mut(&mut records).as_mut_slice(),
                        own,
                        &inner.complete_listings,
                    );
                }
            }
            if rule.uses_records() {
                let hold = rule.stages_needing_records();
                if !hold.is_empty() && (old_records || inner.own_records.is_none()) {
                    // 記録が無いことを確かめられないので、その分だけ出さない (D124)
                    Arc::make_mut(&mut records).retain(|r| !hold.contains(&r.stage.as_str()));
                    problems.push(format!(
                        "「{}」: HR_HR 側の記録を読めないので、キャンセル計上済の取引は出していません",
                        rule.rule.label
                    ));
                } else if inner.own_records.is_none() && rule.judges_without_records() {
                    problems.push(format!(
                        "「{}」: HR_HR 側の記録を読めないので、確かめた取引も出ています",
                        rule.rule.label
                    ));
                } else if old_records && inner.own_records.is_some() {
                    problems.push(format!(
                        "「{}」: HR_HR 側の記録を読めなかったので、前に読めた記録で出しています",
                        rule.rule.label
                    ));
                }
                match &inner.own_records {
                    Some(own) => records::attach(
                        Arc::make_mut(&mut records).as_mut_slice(),
                        own,
                        &inner.complete_listings,
                    ),
                    // 記録が読めないまま「空」とみなすと、間違った「やること」が出る
                    None if !rule.judges_without_records() => continue,
                    None => {}
                }
            }
            if rule.rule.id == super::cancel::BOOKED_RULE && !cancel.notes.is_empty() {
                super::cancel::annotate(Arc::make_mut(&mut records).as_mut_slice(), &cancel);
            }
            if rule.uses_company_deals() {
                // 一度も確かめられていない取引は出さない (確かめずに出すと、キャンセル・次の契約のある取引まで出る。D136)
                let list = Arc::make_mut(&mut records);
                let (mut left_out, mut carried) = (0usize, 0usize);
                let use_result = |r: &mut FlowRecord, d: &read::DealCompanies| {
                    r.company_deals = d.deals.clone();
                    if d.many {
                        r.props
                            .insert(super::detect::MANY_COMPANY_DEALS.into(), "yes".into());
                    }
                };
                list.retain_mut(|r| {
                    let Some(e) = inner.company_deals.get(&r.id) else {
                        left_out += 1;
                        return false;
                    };
                    if !e.latest.unverified {
                        use_result(r, &e.latest);
                        return true;
                    }
                    // 一部が返らなかった: 返った取引だけで「出さない」に決まるなら、それを使う
                    r.company_deals = e.latest.partial.clone();
                    if super::detect::other_contracts_rule_out(rule, r) {
                        return true;
                    }
                    // 決まらなければ、前に全部を確かめた結果を COMPANY_CARRY_LIMIT まで使う
                    match &e.verified {
                        Some((d, at)) if age(now, *at) <= COMPANY_CARRY_LIMIT => {
                            use_result(r, d);
                            carried += 1;
                            true
                        }
                        _ => {
                            left_out += 1;
                            false
                        }
                    }
                });
                if left_out > 0 {
                    problems.push(format!(
                        "「{}」: 同じ会社の取引を{NOT_VERIFIED}が {left_out} 件あります（やることには出していません。次の周回で確かめます）",
                        rule.rule.label
                    ));
                }
                if carried > 0 {
                    problems.push(format!(
                        "「{}」: {CARRIED_NOTE} {carried} 件",
                        rule.rule.label
                    ));
                }
            }
            if rule.rule.kind != RuleKind::Calendar && rec.is_none() && by_hand.is_none() {
                continue;
            }
            let mut out = detect(rule, &records, &ctx);
            // 数える分が 0 件で行が出ないときも、線より前の件数は残す (D273)
            let stale_only = records
                .iter()
                .filter(|r| r.weight == Some(0))
                .find_map(|r| {
                    let n = r.prop(read::STALE_LEFT_OUT)?.parse().ok()?;
                    super::detect::stale_note(rule, n)
                });
            if let Some(note) = stale_only {
                problems.push(format!("「{}」: {note}", rule.rule.label));
            }
            if rule.rule.aggregate == Some(Aggregate::UnitLead) {
                match &units {
                    Some(units) => {
                        let rows = trial::with(|t| {
                            super::unit_rows::attend_rows(rule, &records, &ctx, units, t)
                        });
                        if rows.no_lead > 0 {
                            problems.push(format!(
                                "「{}」: 担当のユニットか、ユニット長が決まっていない商談が {} 件あります（やることには出していません。担当の対応表で確かめると出ます）",
                                rule.rule.label, rows.no_lead
                            ));
                        }
                        lists.extend(rows.lists);
                        out.tasks = rows.tasks;
                    }
                    None => problems.push(format!(
                        "「{}」: ユニットの所属を読めないので出していません",
                        rule.rule.label
                    )),
                }
            }
            if super::unit_rows::APO_ROWS.contains(&rule.rule.id.as_str()) {
                trial::with(|t| super::unit_rows::note_trials(&records, t, &mut out.tasks));
            }
            if let Some(source) = rule.rule.source.filter(|s| s.is_recall()) {
                inner.recall.annotate(source, &mut out.tasks);
            }
            // 始めるかを決めていない決まりは、行を出さず件数だけを知らせる (D203)
            if rule.rule.count_only {
                let n: u32 = out.tasks.drain(..).map(|t| t.count.unwrap_or(1)).sum();
                if n > 0 {
                    problems.push(format!(
                        "「{}」: 当てはまる取引が {n} 件あります（この行は始めていないので、やることには出していません）",
                        rule.rule.label
                    ));
                }
            }
            // 担当ごとの件数は 1 日 1 回なので、いつ数えた件数かを添える
            if matches!(
                rule.rule.aggregate,
                Some(Aggregate::Owner | Aggregate::CountTotal)
            ) {
                if let Some(counts) = inner.owner_counts.get(&rule.rule.id) {
                    let prefix = format!("{}:owner:", rule.rule.id);
                    for t in &mut out.tasks {
                        let at = t
                            .key
                            .strip_prefix(&prefix)
                            .and_then(|id| id.split(':').next())
                            .and_then(|id| counts.get(id))
                            .map(|(_, at)| *at);
                        if let Some(at) = at {
                            t.title =
                                format!("{}（{}時点の件数）", t.title, at.format("%m/%d %H:%M"));
                        }
                    }
                }
            }
            if rec.map_or(by_hand.is_some(), |r| age(now, r.at) < OWNER_MAX_AGE) {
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
            redo.extend(out.redo);
            if let Some(r) = rec {
                problems.extend(r.problems.iter().cloned());
                problems.extend(r.winback.lines(&rule.rule.label));
                if r.truncated {
                    problems.push(format!("「{}」: 件数が多く、{CUT_SHORT}", rule.rule.label));
                }
            }
            if out.missing_start > 0 {
                problems.push(format!(
                    "「{}」: 始まりの日時が読めない取引が {} 件あります（やることには出していません）",
                    rule.rule.label, out.missing_start
                ));
            }
            if out.unverified > 0 {
                problems.push(format!(
                    "「{}」: 同じ会社の取引か契約開始日を確かめられない取引が {} 件あります（やることには出していません）",
                    rule.rule.label, out.unverified
                ));
            }
            // 今のステージの取引を全部読む決まりは、範囲より前の件数も判定で分かる (Search で数えない)
            // 範囲より前の分を別の決まりが数えていれば、そちらに任せる (D198)
            let covered = covered_by_other(&rules, rule);
            if (rule.reads_whole_stage() || rule.rule.count_old) && out.out_of_range > 0 && !covered
            {
                problems.push(format!(
                    "「{}」: {} 日より前から止まっている取引が全社で {} 件あります（やることには出していません）",
                    rule.rule.label,
                    rule.rule.lookback_days.unwrap_or(cfg.lookback_days),
                    out.out_of_range
                ));
            }
            if rule.rule.count_old && inner.old_cut.contains(&rule.rule.id) {
                problems.push(format!(
                    "「{}」: 古い取引は件数が多く、{CUT_SHORT}",
                    rule.rule.label
                ));
            }
        }
        for rule in rules.iter().filter(|r| !covered_by_other(&rules, r)) {
            if let Some(head) = &rule.rule.old_as_count {
                let cutoff = rule.cutoff(today, cfg.lookback_days);
                let old = if rule.rule.rows_since.is_some() {
                    format!("{} より前に入った", cutoff.format("%Y/%-m/%-d"))
                } else {
                    format!("{} 日を過ぎた", (today - cutoff).num_days())
                };
                problems.extend(old_count_line(
                    rule,
                    head,
                    &old,
                    inner.range.get(&rule.rule.id),
                ));
                continue;
            }
            // 退職した人の名前のままの取引は、付け直しの行で古い分も数えているので引く (D193)
            let retired_old = retired_before_cutoff(
                rule,
                inner.owner_counts.get(&rule.rule.id),
                rule.cutoff(today, cfg.lookback_days),
            );
            if let Some((n, at)) = inner
                .range
                .get(&rule.rule.id)
                .map(|(n, at)| (n.saturating_sub(retired_old), at))
                .filter(|(n, _)| *n > 0)
            {
                let days = rule.rule.lookback_days.unwrap_or(cfg.lookback_days);
                problems.push(format!(
                    "「{}」: {days} 日より前から止まっている取引が全社で {n} 件あります（やることには出していません。{}時点、目安）",
                    rule.rule.label,
                    at.format("%m/%d %H:%M")
                ));
            }
        }
        if let Ok(p) = self.promises.lock() {
            let hidden = |x: &ExternalPromise| client.hides_deal(&x.deal_id, &x.deal_name);
            let shown: Vec<ExternalPromise>;
            let list = if p.list.iter().any(hidden) {
                shown = p.list.iter().filter(|x| !hidden(x)).cloned().collect();
                &shown
            } else {
                &p.list
            };
            tasks.extend(external::tasks_from(
                list,
                &external::ExternalCtx {
                    today,
                    cal: &cal,
                    junction_label: external::LABEL,
                    portal_id,
                    fallback_email: &fallback_email(&cfg),
                    instead_email: cfg
                        .roles
                        .get(external::INSTEAD_ROLE)
                        .map(String::as_str)
                        .unwrap_or(""),
                },
            ));
            let old = if p.read_at.is_some() {
                "前に読めた分を出しています"
            } else {
                "まだ出せていません"
            };
            if p.building && p.read_at.is_none() {
                // 一度も組み立て終わっていない間だけ出す (組み立て直しの最中は、前に読めた分で足りる)。
                // 前の回が失敗していれば、その理由も添える (上限で毎回失敗しているときに理由が隠れないように)
                let before = p
                    .problem
                    .as_ref()
                    .map(|why| format!("前の回: {why}。"))
                    .unwrap_or_default();
                problems.push(format!(
                    "「{}」: 案件の記録を組み立てています（{before}{old}）",
                    external::LABEL
                ));
            } else if let Some(why) = &p.problem {
                problems.push(format!("「{}」: {why}（{old}）", external::LABEL));
            }
            // 前の一覧を出しているのに、長く確かめ直せていない (組み立てが止まっているかもしれない)
            // (経過は周回の時計でなく、実際にたった時間で見る)
            if let Some(ago) = p
                .checked_at
                .map(|at| at.elapsed())
                .filter(|ago| p.read_at.is_some() && *ago > PROMISES_STALE)
            {
                let at = chrono::Utc::now().with_timezone(&jst())
                    - chrono::Duration::from_std(ago).unwrap_or_default();
                problems.push(format!(
                    "「{}」: {} 時点の分です（そのあと組み立て直せていません）",
                    external::LABEL,
                    at.format("%m/%d %H:%M")
                ));
            }
            // 材料 (電話の要約・MTG の議事) が増えていなければ、いつの分までかを添える。
            // 0 件を「約束が無い」と読まないため (要約の作成が止まっていることがある)
            if let Some(note) = source_days_note(&p.days, &cal, today) {
                problems.push(format!("「{}」: {note}", external::LABEL));
            }
            if let Some(note) = p.phone.note() {
                problems.push(format!("「{}」: {note}", external::LABEL));
            }
        }
        // 配る前の預かり (J03): 担当ごとの件数の決まり (J04) の行から作り、その人の分を J04 から外す
        for rule in rules
            .iter()
            .filter(|r| r.rule.aggregate == Some(Aggregate::Holding))
        {
            super::detect::apply_holding(rule, &mut tasks, &ctx);
            problems.extend(super::detect::holders_note(rule, &ctx, holders_unread));
        }
        // 済みにした行には、ほかの決まりは譲らない
        let (hidden, mut tasks): (Vec<FlowTask>, Vec<FlowTask>) =
            (tasks.into_iter()).partition(|t| {
                t.can_mark_done && done.contains_key(&t.key) && !redo.contains_key(&t.key)
            });
        apply_yield_to(&rules, cfg.go_live_date, &mut tasks);
        let folded = apply_fold_into(&rules, cfg.go_live_date, &mut tasks);
        // まとめた行の題: 案内を送ってあれば「まだです」と書かない (メールは周回ごとに見る)
        let domains = (self.domains.read()).map_or_else(|_| vec![], |d| d.clone());
        // 案内を見るのは、商談の前日の確認にまとめた行だけ (初回・定期の MTG の行では読まない)
        let apo = |k: &str| (tasks.iter()).any(|t| t.key == k && t.junction == INVITE_PARTNER);
        let apo: HashMap<String, Folded> = (folded.iter())
            .filter(|(k, _)| apo(k))
            .filter_map(|(k, f)| {
                let f = f.iter().find(|f| f.rule != HAND_OVER)?;
                Some((k.clone(), f.clone()))
            })
            .collect();
        let deals = (apo.values())
            .map(|f| (f.deal_id.clone(), (f.entered, f.meeting)))
            .collect();
        let invites = super::drafts::premeeting::invites_sent(client, &deals, &domains).await;
        note_invites(&apo, &invites, &mut tasks);
        let mut folded = (folded.into_iter())
            .map(|(k, f)| (k, f.into_iter().map(FoldedRow::from).collect()))
            .collect();
        // 1 人がさばける量にする (D245・D248・D249)。周回の関数を大きくしないよう、別の関数で行う
        let parts = Box::pin(inner.fit_volume(
            audit,
            &rules,
            &cfg,
            &owners,
            &cal,
            today,
            &done,
            &mut tasks,
            &mut lists,
            &mut problems,
            &mut folded,
        ))
        .await;
        super::unit_rows::mention(&rules, &deal_owners, cfg.go_live_date, &mut tasks);
        let names = owners
            .values()
            .filter(|o| !o.name.trim().is_empty())
            .map(|o| (o.email.trim().to_ascii_lowercase(), o.name.clone()))
            .collect();
        problems.extend(super::unit_rows::fill_people(
            &rules,
            units.as_ref(),
            &names,
            today,
            cfg.go_live_date,
            &mut tasks,
        ));
        tasks.extend(hidden);
        sort_tasks(&mut tasks);
        // 定義・担当者を読めて、記録を読む決まり全部を一度は読もうとしたか (担当ごとの件数は数え終わりを待たない)。
        // 読めなかった決まりは problems に出し、ほかの決まりの結果と as_of は出す
        // 全部が読めなかった最初の周回は「0 件」と読ませないよう、少なくとも 1 つ読めるまで as_of を出さない
        let waited: Vec<&ResolvedRule> = rules
            .iter()
            // HR_HR の中の計算を待つ決まり・預かりは、読めない理由を problems に出すので待たない
            .filter(|r| {
                r.rule.kind != RuleKind::Calendar
                    && r.rule.source.is_none()
                    && r.rule.aggregate != Some(Aggregate::Holding)
            })
            .collect();
        // 記録を Search で読む決まりのうち、まだ一度も読めていないもの
        let searched: Vec<&ResolvedRule> = rules.iter().filter(|r| reads_records(r)).collect();
        let unread_rules = searched
            .iter()
            .filter(|r| !inner.records.contains_key(&r.rule.id))
            .count() as u32;
        let complete = pipelines.is_some()
            && inner.owners.is_some()
            && waited.iter().all(|r| {
                inner.records.contains_key(&r.rule.id) || inner.attempted.contains(&r.rule.id)
            })
            && (searched.is_empty()
                || searched
                    .iter()
                    .any(|r| inner.records.contains_key(&r.rule.id)));
        inner.ever_complete |= complete;
        let ever_complete = inner.ever_complete;
        let owner_emails = owners
            .iter()
            .map(|(id, o)| (id.clone(), o.email.to_ascii_lowercase()))
            .collect();
        let owners = inner.owners.clone();
        let diag = super::cycle_log::CycleDiag {
            rules: (cfg.rules.iter())
                .filter(|r| r.enabled)
                .map(|r| (r.id.clone(), r.label.clone()))
                .collect(),
            unread: (searched.iter())
                .filter(|r| !inner.records.contains_key(&r.rule.id))
                .map(|r| r.rule.id.clone())
                .collect(),
            winback_pending: (rules.iter())
                .filter_map(|r| {
                    let n = inner.records.get(&r.rule.id)?.winback.pending;
                    (n > 0).then(|| (r.rule.id.clone(), n))
                })
                .collect(),
        };
        drop(inner);
        let snap = Snapshot {
            as_of: ever_complete.then_some(now),
            failed,
            problems,
            tasks,
            cadence_minutes: cfg.cadence_minutes,
            stats,
            owner_emails,
            deal_owners,
            entered,
            made_at: Some(Instant::now()),
            go_live: cfg.go_live_date,
            unread_rules,
            owners,
            folded,
            lists,
            parts,
            diag,
        };
        if let Ok(mut r) = self.redo.write() {
            *r = redo;
        }
        if let Ok(mut s) = self.snapshot.write() {
            *s = snap;
        }
        stats
    }

    /// 担当ごとの件数 (J04) を、周回が残した仕事の分だけ全員まとめて数える。周回のあとに呼び、結果は次の周回で出る。
    /// 数える Search は担当者 1 人に 1 回 (動かし始める日が窓の中にある間は 2 回)。
    /// 途中で読めなくなるか [`OWNER_COUNTS_LIMIT`] を過ぎたら、数えた分を残してやめる (残りは次の周回のあとに続きから)
    pub async fn count_owners(
        &self,
        client: &HubSpotClient,
        now: DateTime<FixedOffset>,
    ) -> ReadStats {
        self.count_owners_within(client, now, OWNER_COUNTS_LIMIT)
            .await
    }

    pub(super) async fn count_owners_within(
        &self,
        client: &HubSpotClient,
        now: DateTime<FixedOffset>,
        limit: Duration,
    ) -> ReadStats {
        let _guard = self.cycle.lock().await;
        let started = Instant::now();
        let mut stats = ReadStats::default();
        let recall = self.inner.lock().await.recall_job.take();
        if let Some(job) = recall {
            let mut s = ReadStats::default();
            let got = super::recall::read(
                client,
                &job.rule,
                &job.pipelines,
                &job.owners,
                now,
                &job.cal,
                job.lookback,
                &mut s,
            )
            .await;
            tracing::info!(
                searches = s.searches,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "flow: 再架電日が来た取引を読みました"
            );
            stats.add(s);
            let mut inner = self.inner.lock().await;
            inner.recall_failed = got.is_err().then_some(now);
            match got {
                Ok(r) => inner.recall = r,
                Err(e) => {
                    tracing::warn!(
                        error_kind = e.error_kind(),
                        "flow: 再架電日が来た取引を読めませんでした"
                    )
                }
            }
        }
        let mut jobs = std::mem::take(&mut self.inner.lock().await.owner_jobs);
        // 全部で 1 行の件数は検索 1〜2 回で済むので、時間の上限に掛からないよう先に数える
        jobs.sort_by_key(|j| j.rule.rule.aggregate != Some(super::rules::Aggregate::CountTotal));
        let mut left = HashMap::new();
        for job in jobs {
            let mut counted = Vec::new();
            let mut stopped = false;
            let total = job.todo.len();
            for id in job.todo {
                if started.elapsed() >= limit {
                    tracing::warn!(rule = %job.rule.rule.id, counted = counted.len(), "flow: 担当ごとの件数を時間の上限で切り上げました");
                    break;
                }
                let mut s = ReadStats::default();
                let r = if id == super::detect::TOTAL_KEY {
                    read::count_total(
                        client,
                        &job.rule,
                        &job.pipelines,
                        job.today,
                        &job.cal,
                        job.lookback,
                        &mut s,
                    )
                    .await
                } else if id == ORPHANS {
                    read::count_orphans(
                        client,
                        &job.rule,
                        &job.pipelines,
                        job.today,
                        &job.cal,
                        job.lookback,
                        &job.property,
                        &job.retired,
                        job.split,
                        &mut s,
                    )
                    .await
                } else {
                    read::count_for_owner(
                        client,
                        &job.rule,
                        &job.pipelines,
                        job.today,
                        &job.cal,
                        job.lookback,
                        &job.property,
                        &id,
                        job.split,
                        &mut s,
                    )
                    .await
                };
                stats.add(s);
                match r {
                    Ok(r) => counted.push((id, (r, now))),
                    Err(e) => {
                        tracing::warn!(rule = %job.rule.rule.id, error_kind = e.error_kind(), "flow: 担当ごとの件数を数えられませんでした");
                        stopped = true;
                        break;
                    }
                }
            }
            let mut inner = self.inner.lock().await;
            let rule = job.rule.rule.id;
            if total > counted.len() {
                left.insert(rule.clone(), total - counted.len());
            }
            if stopped {
                inner.owner_failed.insert(rule.clone());
            } else {
                inner.owner_failed.remove(&rule);
            }
            inner.owner_counts.entry(rule).or_default().extend(counted);
        }
        self.inner.lock().await.owner_left = left;
        stats
    }

    /// 周回の中身をログに出す ([`super::cycle_log`])。出すかは `gate` が決める
    pub async fn log_cycle(&self, gate: &mut super::cycle_log::Gate, audit: Option<&AuditDb>) {
        let stored = super::cycle_log::StoredView::of(&self.settings(audit).await);
        let snap = self.snapshot();
        let tasks: Vec<&FlowTask> = (snap.tasks.iter()).filter(|t| !self.is_hidden(t)).collect();
        let lines = super::cycle_log::build(
            &snap.diag,
            &tasks,
            snap.go_live,
            &snap.problems,
            &self.owner_counts_left(),
            &stored,
        );
        if !gate.open(Instant::now(), &lines.changing) {
            return;
        }
        for l in lines.counts.iter().chain(&lines.changing) {
            tracing::info!("{l}");
        }
        tracing::info!("{}", lines.unassigned);
    }

    /// 直近に数えたとき、担当ごとの件数を数え残した担当者の人数 (決まりID, 人数)。周回の途中なら空
    pub fn owner_counts_left(&self) -> Vec<(String, usize)> {
        let Ok(inner) = self.inner.try_lock() else {
            return Vec::new();
        };
        let mut v: Vec<(String, usize)> = (inner.owner_left.iter())
            .map(|(k, n)| (k.clone(), *n))
            .collect();
        v.sort();
        v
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
        let stale = snap.failed || snap.is_old(now);
        // as_of が空 (全部の決まりをまだ一度も読めていない) のときの案内は画面が出す
        // 件数の文には桁の区切りを入れる (朝の知らせも同じ文を使う)
        let commas = |mut t: FlowTask| {
            t.action = crate::handlers::helpers::group_counts(&t.action);
            t
        };
        let problems = (snap.problems.iter())
            .map(|p| crate::handlers::helpers::group_counts(p))
            .collect();
        FlowTasksResponse {
            as_of: snap
                .as_of
                .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
                .unwrap_or_default(),
            stale,
            enabled: true,
            problems,
            unread_rules: snap.unread_rules,
            carried: snap
                .tasks
                .iter()
                .filter(|t| is_carried(t, snap.go_live))
                .filter(|t| !self.is_hidden(t))
                .filter(|t| filter(t))
                .cloned()
                .map(commas)
                .collect(),
            tasks: snap
                .tasks
                .into_iter()
                .filter(|t| !is_carried(t, snap.go_live))
                .filter(|t| !self.is_hidden(t))
                .filter(|t| filter(t))
                .map(commas)
                .collect(),
        }
    }
}

/// 数え直しが途中で切れ、前に数えた件数のままの担当があることの知らせ
fn old_counts_note(label: &str, ids: &[String]) -> Option<String> {
    let people = ids.iter().filter(|id| *id != ORPHANS).count();
    let mut who = Vec::new();
    if people > 0 {
        who.push(if ids.iter().any(|id| id == super::detect::TOTAL_KEY) {
            "この行".to_string()
        } else {
            format!("担当者 {people} 人分")
        });
    }
    if people < ids.len() {
        who.push("退職した人・担当が空の分".into());
    }
    (!who.is_empty()).then(|| {
        format!(
            "「{label}」: {}は、前に数えた件数のままです（数え直しが時間内に終わりませんでした。続きを数え、次の周回で出します）",
            who.join("と、")
        )
    })
}

/// この決まりの見る範囲より前の分を、別の決まりが数えているか (D198・D236)
fn covered_by_other(rules: &[ResolvedRule], rule: &ResolvedRule) -> bool {
    (rules.iter()).any(|o| o.rule.older_of.as_deref() == Some(rule.rule.id.as_str()))
}

/// 記録を HubSpot の Search で読む決まりか (暦・担当ごとの件数・預かり・HR_HR の中の計算は読まない)
fn reads_records(r: &ResolvedRule) -> bool {
    r.rule.kind != RuleKind::Calendar
        && r.rule.source.is_none()
        && !matches!(
            r.rule.aggregate,
            Some(Aggregate::Owner | Aggregate::CountTotal | Aggregate::Holding)
        )
}

/// 動かし始める日より前から残っている「やること」か (D108: 始まりも期限も動かし始める日より前のものだけ。
/// 期限が動かし始める日以降なら普通に出し、過ぎれば期限切れにする)
pub fn is_carried(t: &FlowTask, go_live: Option<chrono::NaiveDate>) -> bool {
    let Some(g) = go_live else {
        return false;
    };
    let started_before = DateTime::parse_from_rfc3339(&t.started_at)
        .map(|d| d.with_timezone(&jst()).date_naive() < g)
        .unwrap_or(false);
    // 期限の無い行 (担当ごとの件数など) は始まりだけで決める
    let due_before = match chrono::NaiveDate::parse_from_str(&t.due_on, "%Y-%m-%d") {
        Ok(d) => d < g,
        Err(_) => t.due_on.is_empty(),
    };
    started_before && due_before
}

/// 同じ会社の新しい取引を確かめられなかった取引 ([`COMPANY_UNVERIFIED`](super::detect::COMPANY_UNVERIFIED)) に、
/// 前に確かめた結果を写す。前の結果も無い取引は外し、その件数を返す
/// 前に確かめた結果は、確かめてから [`COMPANY_CARRY_LIMIT`] までで、解約に入った時刻が同じときだけ使う。
/// 戻り値は (外した件数, 前の結果を使った件数)。確かめられた取引には確かめた時刻を入れる
pub(crate) fn carry_company_checks(
    records: &mut Vec<FlowRecord>,
    prev: Option<&[FlowRecord]>,
    now: DateTime<FixedOffset>,
) -> (usize, usize) {
    use super::detect::{COMPANY_CHECKED_AT, COMPANY_UNVERIFIED};
    use super::rules::CURRENT_STAGE_ENTERED;
    let before = records.len();
    let mut carried = 0;
    records.retain_mut(|r| {
        if r.props.get(COMPANY_UNVERIFIED).map(String::as_str) != Some("yes") {
            if r.newer_company_deal.is_some() {
                r.props.insert(COMPANY_CHECKED_AT.into(), now.to_rfc3339());
            }
            return true;
        }
        let fresh = |p: &FlowRecord| {
            (p.props.get(COMPANY_CHECKED_AT))
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .is_some_and(|t| age(now, t) <= COMPANY_CARRY_LIMIT)
        };
        let old = (prev.into_iter().flatten()).find(|p| {
            p.id == r.id
                && p.newer_company_deal.is_some()
                && !p.props.contains_key(COMPANY_UNVERIFIED)
                && p.props.get(CURRENT_STAGE_ENTERED) == r.props.get(CURRENT_STAGE_ENTERED)
                && fresh(p)
        });
        match old {
            Some(p) => {
                r.newer_company_deal = p.newer_company_deal;
                r.props.remove(COMPANY_UNVERIFIED);
                if let Some(t) = p.props.get(COMPANY_CHECKED_AT) {
                    r.props.insert(COMPANY_CHECKED_AT.into(), t.clone());
                }
                carried += 1;
                true
            }
            None => false,
        }
    });
    (before - records.len(), carried)
}

/// 同じ会社のほかの取引だけに架電禁止が付いている取引に添える文 (D202)
pub const COMPANY_NO_CALL_NOTE: &str =
    "同じ会社の別の取引に架電禁止の印があります。かける前に確かめる";

/// 「再契約の先」の決まり (D150) と架電禁止の決まり (D202) で外した・確かめられなかった件数
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct WinbackCounts {
    /// 架電禁止・担当者ブロック・着信拒否の会社
    pub blocked: usize,
    /// 契約が続いている会社
    pub contracted: usize,
    /// 始まり (失注・解約) より後に、同じ会社の取引ができた会社
    pub newer: usize,
    /// 同じ会社の取引を確かめられなかった
    pub unread: usize,
    /// 1 周の上限で、まだ確かめていない
    pub pending: usize,
    /// 架電禁止だけを見る決まり (D202)
    pub no_call_only: bool,
}

impl WinbackCounts {
    /// やることの一覧に出す注意
    pub(crate) fn lines(&self, label: &str) -> Vec<String> {
        let mut out = Vec::new();
        if self.no_call_only && self.blocked > 0 {
            out.push(format!(
                "「{label}」: 架電禁止・ブロックの理由か「架電禁止先」の印がある {} 件を出していません（かけないでください）",
                self.blocked
            ));
        } else if self.blocked + self.contracted + self.newer > 0 {
            let newer = if self.newer > 0 {
                format!("、あとから同じ会社の取引ができた会社 {} 件", self.newer)
            } else {
                String::new()
            };
            out.push(format!(
                "「{label}」: 「再契約の先」の一覧と同じ決まりで、架電禁止・担当者ブロック・着信拒否の会社 {} 件と、契約が続いている会社 {} 件{newer}を出していません",
                self.blocked, self.contracted
            ));
        }
        if self.unread > 0 {
            out.push(format!(
                "「{label}」: 架電禁止の会社でないかを確かめられなかった取引が {} 件あります（やることには出していません。次の周回で確かめます）",
                self.unread
            ));
        }
        if self.pending > 0 {
            out.push(format!(
                "「{label}」: 架電禁止の会社でないかを、{NOT_VERIFIED}が {} 件あります（確かめ中なので、やることには出していません。1 周 {WINBACK_CHECKS_PER_CYCLE} 件ずつ確かめます）",
                self.pending
            ));
        }
        out
    }
}

/// 「再契約の先」の決まり ([`Condition::WinbackClear`]) と、架電禁止だけを見る決まり ([`Condition::NoCallClear`]。D202) の答えを、出す日になった取引に入れる (D150)。
/// - その取引そのものの架電禁止理由・ブロック理由・架電禁止先の印・架電禁止のステージは、毎周、今読んだ値で見て、
///   付いていればすぐ外す (前の答えがあっても。HubSpot の読み取りは増えない)
/// - 前の周回の答えは、確かめてから [`WINBACK_CARRY_LIMIT`] までで、解約に入った時刻が同じときだけ使う
///   (確かめられなかった答えは使わない)
/// - 答えの無い取引を始まりの古い順に `budget` 件まで、一覧と同じ関数で確かめ、その先は `pending` にする。
///   枠が余れば、確かめてから [`WINBACK_REFRESH_AFTER`] を過ぎた答えを古い順に確かめ直す (期限がまとめて切れて行が減らないように)
/// - 読み取りに失敗したら、その回に確かめる分のうち答えの無い取引を `unread` にする (確かめ直しの分は前の答えのまま)
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_winback(
    client: &HubSpotClient,
    rule: &ResolvedRule,
    records: &mut [FlowRecord],
    prev: Option<&[FlowRecord]>,
    now: DateTime<FixedOffset>,
    today: chrono::NaiveDate,
    cal: &BusinessCalendar,
    no_call: &[super::rules::NoCallStage],
    lookback: u32,
    budget: usize,
    stats: &mut ReadStats,
) -> WinbackCounts {
    use super::detect::{WINBACK, WINBACK_CHECKED_AT, WINBACK_NOTES};
    use super::rules::CURRENT_STAGE_ENTERED;
    use crate::crm::call_queue::WinbackVerdict;
    const DECIDED: [&str; 4] = ["show", "blocked", "contracted", "newer"];
    let as_hubspot = |r: &FlowRecord| {
        let mut properties: BTreeMap<String, Option<String>> = r
            .props
            .iter()
            .map(|(k, v)| (k.clone(), Some(v.clone())))
            .collect();
        properties.insert("pipeline".into(), Some(r.pipeline.clone()));
        properties.insert("dealstage".into(), Some(r.stage.clone()));
        crate::hubspot::HubSpotRecord {
            id: r.id.clone(),
            properties,
            created_at: None,
            updated_at: None,
            archived: false,
        }
    };
    // 架電禁止だけを見る決まり (D202) と、同じ会社だけに付いているときに添えて出すか
    let note = (rule.rule.conditions.iter()).find_map(|c| match c {
        Condition::NoCallClear { company_note } => Some(*company_note),
        _ => None,
    });
    let soft = (rule.rule.conditions).contains(&Condition::WinbackClear { company_soft: true });
    let cutoff = rule.cutoff(today, lookback);
    // (始まり, 位置): 答えの無い取引と、確かめ直す取引 (確かめた時刻)
    let mut need: Vec<(chrono::NaiveDate, usize)> = Vec::new();
    let mut refresh: Vec<(DateTime<FixedOffset>, usize)> = Vec::new();
    for (i, r) in records.iter_mut().enumerate() {
        for k in [WINBACK, WINBACK_CHECKED_AT, WINBACK_NOTES] {
            r.props.remove(k);
        }
        let Some(start) = super::detect::start_with(rule, r, cal) else {
            continue;
        };
        // 出す日になっていない取引と、同じ会社の新しい取引で消えると決まった取引は確かめない
        let newer = r.newer_company_deal == Some(true)
            && r.prop(super::detect::MANY_COMPANY_DEALS) != Some("yes");
        if start.date_naive() > today || newer {
            continue;
        }
        // ほかの条件ですでに外れる取引 (始まりより後に架電したなど) は確かめない (D152)
        if super::detect::fails_before_winback(rule, r, start, today, cal) {
            continue;
        }
        let blocked =
            crate::flow::drafts::winback::blocked_reason(&as_hubspot(r).properties, no_call)
                .is_some();
        // 今のステージの取引を全部読む決まりの、範囲より前の取引は、行に出さず件数だけなので会社までは確かめない
        if note.is_some() && start.date_naive() < cutoff {
            if !blocked {
                r.props.insert(WINBACK.into(), "show".into());
            }
            continue;
        }
        // その取引そのものに架電禁止が付いていれば、前の答えによらずすぐ外す
        if blocked {
            r.props.insert(WINBACK.into(), "blocked".into());
            continue;
        }
        let old = (prev.into_iter().flatten()).find_map(|p| {
            let at = (p.props.get(WINBACK_CHECKED_AT))
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())?;
            (p.id == r.id
                && p.prop(WINBACK).is_some_and(|v| DECIDED.contains(&v))
                && p.props.get(CURRENT_STAGE_ENTERED) == r.props.get(CURRENT_STAGE_ENTERED)
                && age(now, at) <= WINBACK_CARRY_LIMIT)
                .then_some((p, at))
        });
        match old {
            Some((p, at)) => {
                for k in [WINBACK, WINBACK_CHECKED_AT, WINBACK_NOTES] {
                    if let Some(v) = p.props.get(k) {
                        r.props.insert(k.into(), v.clone());
                    }
                }
                if age(now, at) >= WINBACK_REFRESH_AFTER {
                    refresh.push((at, i));
                }
            }
            None => need.push((start.date_naive(), i)),
        }
    }
    need.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| records[a.1].id.cmp(&records[b.1].id))
    });
    refresh.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| records[a.1].id.cmp(&records[b.1].id))
    });
    let (now_check, later) = need.split_at(need.len().min(budget));
    let room = budget - now_check.len();
    let check: Vec<usize> = now_check
        .iter()
        .map(|(_, i)| *i)
        .chain(refresh.iter().take(room).map(|(_, i)| *i))
        .collect();
    if !check.is_empty() {
        let list: Vec<(crate::hubspot::HubSpotRecord, Option<i64>)> = check
            .iter()
            .map(|i| {
                let r = &records[*i];
                let entered = r
                    .prop(CURRENT_STAGE_ENTERED)
                    .and_then(super::detect::parse_hubspot_time)
                    .map(|t| t.timestamp_millis());
                (as_hubspot(r), entered)
            })
            .collect();
        stats.other_calls += 3;
        let answers =
            crate::crm::call_queue::check_winback(client, &list, no_call, note.is_none(), soft)
                .await;
        if let Err(e) = &answers {
            tracing::warn!(rule = %rule.rule.id, error_kind = e.error_kind(), "flow: 再契約の先の決まりで確かめられませんでした");
        }
        for i in &check {
            let r = &mut records[*i];
            let answer = answers.as_ref().ok().and_then(|m| m.get(&r.id));
            // 確かめ直しで読めなかったときは、前の答えのまま (期限までは使える)
            if answer.is_none() && r.props.contains_key(WINBACK) {
                continue;
            }
            r.props.remove(WINBACK_NOTES);
            let v = match answer {
                Some(WinbackVerdict::Show(notes)) => {
                    // 取引の多い会社の注意は、同じ会社の取引を読む決まり (J25 など) では行に別に添えている
                    let separate = r.prop(super::detect::MANY_COMPANY_DEALS) == Some("yes")
                        && rule
                            .rule
                            .conditions
                            .iter()
                            .any(Condition::uses_other_contracts);
                    let notes: Vec<&str> = notes
                        .iter()
                        .map(String::as_str)
                        .filter(|n| !separate || *n != super::detect::MANY_COMPANY_DEALS_NOTE)
                        .collect();
                    if !notes.is_empty() {
                        r.props.insert(WINBACK_NOTES.into(), notes.join("／"));
                    }
                    "show"
                }
                // 本部一括・リスト被りは「かけるな」ではないので、どの決まりでも理由を添えて出す (D204)
                Some(WinbackVerdict::CompanySoft(notes)) => {
                    r.props.insert(WINBACK_NOTES.into(), notes.join("／"));
                    "show"
                }
                Some(WinbackVerdict::Blocked) if note == Some(true) => {
                    r.props
                        .insert(WINBACK_NOTES.into(), COMPANY_NO_CALL_NOTE.into());
                    "show"
                }
                Some(WinbackVerdict::Blocked) => "blocked",
                Some(WinbackVerdict::Contracted) => "contracted",
                Some(WinbackVerdict::NewerDeal) => "newer",
                Some(WinbackVerdict::Unread) | None => "unread",
            };
            r.props.insert(WINBACK.into(), v.into());
            if v == "unread" {
                r.props.remove(WINBACK_CHECKED_AT);
            } else {
                r.props.insert(WINBACK_CHECKED_AT.into(), now.to_rfc3339());
            }
        }
    }
    for (_, i) in later {
        records[*i].props.insert(WINBACK.into(), "pending".into());
    }
    let mut c = WinbackCounts {
        no_call_only: note.is_some(),
        ..Default::default()
    };
    for r in records.iter() {
        match r.prop(WINBACK) {
            Some("blocked") => c.blocked += 1,
            Some("contracted") => c.contracted += 1,
            Some("newer") => c.newer += 1,
            Some("unread") => c.unread += 1,
            Some("pending") => c.pending += 1,
            _ => {}
        }
    }
    c
}

/// 求人の公開の状態を読めなかった取引に、前に読めた状態を写す (D133。前も無ければ今の形のまま出す)
pub(crate) fn carry_listing_states(records: &mut [FlowRecord], prev: Option<&[FlowRecord]>) {
    use super::detect::{CHECK_FROM, CHECK_LISTINGS, LIVE_LISTING, PENDING_LISTING};
    for r in records
        .iter_mut()
        .filter(|r| !r.props.contains_key(LIVE_LISTING))
    {
        let Some(p) = (prev.into_iter().flatten()).find(|p| p.id == r.id) else {
            continue;
        };
        for k in [LIVE_LISTING, PENDING_LISTING, CHECK_LISTINGS, CHECK_FROM] {
            if let Some(v) = p.props.get(k) {
                r.props.insert(k.into(), v.clone());
            }
        }
    }
}

/// 同じ取引に `yield_to` の決まりの「やること」が出ていれば、その決まりの行を外す (例: J08b が出たら J07 を消す)。
/// 相手が「前から残っているもの」にたたまれる行なら、ふつうの行は譲らない (新しい仕事が見えなくなるため)。
/// どちらも前からのものなら譲る (同じ取引を 2 件と数えないため)
pub(crate) fn apply_yield_to(
    rules: &[ResolvedRule],
    go_live: Option<chrono::NaiveDate>,
    tasks: &mut Vec<FlowTask>,
) {
    for rule in rules.iter().filter(|r| !r.rule.yield_to.is_empty()) {
        // 取引ごとに、相手の行がどれも「前から残っているもの」か
        let mut shown: HashMap<(FlowObjectType, String), bool> = HashMap::new();
        for t in tasks
            .iter()
            .filter(|t| rule.rule.yield_to.contains(&t.junction) && !t.object_id.is_empty())
        {
            let old = is_carried(t, go_live);
            *(shown.entry((t.object_type, t.object_id.clone()))).or_insert(true) &= old;
        }
        if shown.is_empty() {
            continue;
        }
        tasks.retain(|t| {
            t.junction != rule.rule.id
                || match shown.get(&(t.object_type, t.object_id.clone())) {
                    None => true,
                    Some(partner_old) => *partner_old && !is_carried(t, go_live),
                }
        });
    }
}

/// 同じ取引・同じ担当に `fold_into` の相手の行が出ていれば、この決まりの行を外し、相手の題に文を添える。
/// 担当が違えば両方出す。担当の付け直しの行と、相手だけが「前から残っているもの」の行はまとめない。
/// 戻り値は、まとめた先の行の key → まとめた決まりの ID (まとめた先の下書きに、消えた行の分も並べるため)
pub(crate) fn apply_fold_into(
    rules: &[ResolvedRule],
    go_live: Option<chrono::NaiveDate>,
    tasks: &mut Vec<FlowTask>,
) -> HashMap<String, Vec<Folded>> {
    let mut out: HashMap<String, Vec<Folded>> = HashMap::new();
    for rule in rules {
        let Some(spec) = &rule.rule.fold_into else {
            continue;
        };
        let mut folded: HashSet<String> = HashSet::new();
        let mut noted: HashMap<String, Folded> = HashMap::new();
        let own = |t: &&FlowTask| {
            t.junction == rule.rule.id && t.assignee_source != super::AssigneeSource::Instead
        };
        for t in tasks.iter().filter(own) {
            let of = |to: &str| {
                tasks.iter().find(|p| {
                    p.junction == to
                        && !p.object_id.is_empty()
                        && (p.object_type, &p.object_id) == (t.object_type, &t.object_id)
                        && p.assignee_email.is_some()
                        && p.assignee_email == t.assignee_email
                        && (!is_carried(p, go_live) || is_carried(t, go_live))
                })
            };
            if let Some(p) = spec.targets().find_map(of) {
                folded.insert(t.key.clone());
                let from = Folded {
                    rule: rule.rule.id.clone(),
                    note: spec.note.clone(),
                    deal_id: t.object_id.clone(),
                    entered: super::detect::parse_hubspot_time(&t.started_at),
                    started_at: t.started_at.clone(),
                    meeting: (p.meeting_on.as_ref().or(t.meeting_on.as_ref()))
                        .and_then(|d| d.parse().ok()),
                };
                noted.insert(p.key.clone(), from);
            }
        }
        tasks.retain(|t| !folded.contains(&t.key));
        for t in tasks.iter_mut() {
            if let Some(from) = noted.remove(&t.key) {
                t.title = format!("{}（{}）", t.title, from.note);
                out.entry(t.key.clone()).or_default().push(from);
            }
        }
    }
    out
}

/// 別の決まりの行をまとめた記録 ([`apply_fold_into`])
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Folded {
    /// まとめた (消えた) 決まりの ID
    pub rule: String,
    /// 題に添えた文
    pub note: String,
    pub deal_id: String,
    /// 消えた行の始まり (アポ日確定に入った日時)
    pub entered: Option<DateTime<FixedOffset>>,
    /// いまの商談の日
    pub meeting: Option<chrono::NaiveDate>,
    /// 消えた行の始まり (行に書いてある形のまま)
    pub started_at: String,
}

/// まとめた先の行に残す、消えた行 (下書きを並べるため)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoldedRow {
    pub rule: String,
    pub started_at: String,
}

impl From<Folded> for FoldedRow {
    fn from(f: Folded) -> Self {
        Self {
            rule: f.rule,
            started_at: f.started_at,
        }
    }
}

/// 商談の前日の確認。受け取り・会議と案内の行 (J06b・J06c) をまとめる先
pub(crate) const INVITE_PARTNER: &str = "J07";
/// BPO のアポを FS に渡す行。前日の確認にまとめても、案内のメールは見ない (D263)
pub(crate) const HAND_OVER: &str = "J06";

/// まとめた行の題に添えた文を、案内を送ったかに合わせて直す。まだなら「まだです」のまま
pub(crate) fn note_invites(
    folded: &HashMap<String, Folded>,
    invites: &BTreeMap<String, InviteSent>,
    tasks: &mut [FlowTask],
) {
    for t in tasks.iter_mut() {
        let Some(f) = folded.get(&t.key) else {
            continue;
        };
        let note = match invites.get(&f.deal_id) {
            Some(InviteSent::On(day)) => format!("案内らしいメールを {day} に送っています"),
            Some(InviteSent::Unsure(day)) => unsure_text(day),
            Some(InviteSent::NotYet) => continue,
            _ => "案内をもう送ったかは確かめられていません".to_string(),
        };
        if let Some(title) = t.title.strip_suffix(&format!("（{}）", f.note)) {
            t.title = format!("{title}（{note}）");
        }
    }
}

/// `read_daily_at` の決まりを読み直すか: 今日のその時刻を過ぎていて、最後に読んだのがその時刻より前
pub(crate) fn daily_read_due(
    last: DateTime<FixedOffset>,
    now: DateTime<FixedOffset>,
    at: chrono::NaiveTime,
) -> bool {
    let now = now.with_timezone(&jst()).naive_local();
    let mark = now.date().and_time(at);
    now >= mark && last.with_timezone(&jst()).naive_local() < mark
}

/// 退職した人の名前のままの取引 (D193) のうち、見る範囲より前に始まった分の件数。
/// 付け直しの行に入っているので、「範囲より前から止まっている取引」の件数から引く
fn retired_before_cutoff(
    rule: &ResolvedRule,
    counts: Option<&OwnerCounts>,
    cutoff: chrono::NaiveDate,
) -> u64 {
    let Some((recs, _)) = counts.and_then(|c| c.get(ORPHANS)) else {
        return 0;
    };
    let Some(start) = rule.rule.start_property.as_deref() else {
        return 0;
    };
    recs.iter()
        .filter(|r| r.prop(read::ORPHAN_KIND) == Some(read::ORPHAN_RETIRED))
        .filter(|r| {
            r.prop(start)
                .and_then(super::detect::parse_hubspot_time)
                .is_some_and(|t| t.date_naive() < cutoff)
        })
        .map(|r| u64::from(r.weight.unwrap_or(1)))
        .sum()
}

/// `old_as_count` の決まりの、1 件ずつ出さない分の件数の文 (D131)。
/// 数えた値が無ければ、無いとは読ませず、確かめられていないと書く (朝の知らせが拾う [`NOT_COUNTED`] などの言葉は使わない)
fn old_count_line(
    rule: &ResolvedRule,
    head: &str,
    old: &str,
    counted: Option<&(u64, DateTime<FixedOffset>)>,
) -> Option<String> {
    let noun = match rule.rule.object {
        super::rules::ObjectKind::Applicant => "応募",
        super::rules::ObjectKind::Deal => "取引",
    };
    let label = &rule.rule.label;
    match counted {
        Some((0, _)) => None,
        Some((n, at)) => Some(format!(
            "「{label}」: {head} {old}{noun}が {n} 件あります（やることには出していません。{}時点）",
            at.format("%m/%d %H:%M")
        )),
        None => Some(format!(
            "「{label}」: {old}{noun}の件数はまだ確かめられていません（やることには出していません）"
        )),
    }
}

/// 範囲より前の件数を数える決まりか (取り込みの集計と、元の日が過ぎたら消える決まりは数えない)
pub(crate) fn counts_out_of_range(rule: &ResolvedRule) -> bool {
    use super::rules::{Aggregate, Condition};
    if rule.rule.kind == RuleKind::Calendar
        || matches!(
            rule.rule.aggregate,
            Some(Aggregate::ImportName | Aggregate::Holding)
        )
        || rule.uses_records()
        // 今のステージの取引を全部読む決まりは、判定で数えた件数を出す
        || rule.reads_whole_stage()
        || rule.rule.source.is_some()
        // 出すのは元の行を済みにした取引だけなので、数えると全部の取引になる
        || rule.rule.after_done.is_some()
    {
        return false;
    }
    // 範囲より前の件数は Search の total で数えるので、Search に入れられる条件 (空・値) だけの決まりに限る。
    // ほかの条件 (始まりより後の架電・同じ会社の新しい取引・2 つの項目が同じ・チーム・日付) を持つ決まりは、
    // 消えるはずの取引まで「止まっている」に数えてしまうので数えない
    rule.rule.conditions.iter().all(|c| {
        matches!(
            c,
            Condition::Empty { .. }
                | Condition::NotEmpty { .. }
                | Condition::Eq { .. }
                | Condition::In { .. }
                // キャンセルになった契約は年に数件なので、混じっても目安の数を変えない
                | Condition::ContractNotCancelled { .. }
                // 数は目安なので、続きの契約が混じっても今までどおり数える (D167)
                | Condition::Renewal { renewal: false, .. }
                // 範囲より前に始まった行は、契約開始から何か月もたっているので必ず成り立つ (D139)
                | Condition::DaysPassedSince { .. }
                // 範囲より前 (満了から 1 年より前) に始まった行は、待つ日を過ぎているので必ず成り立つ
                | Condition::WaitUnlessStage { .. }
        )
    })
}

pub(super) fn load_settings(audit: &AuditDb) -> Option<StoredSettings> {
    let rows = audit
        .turso()
        .query(
            "SELECT key, value, updated_by, updated_at FROM flow_settings WHERE key IN (?1, ?2, ?3, ?4, ?5)",
            &[
                &SETTINGS_KEY,
                &HOLDERS_KEY,
                &ROLES_KEY,
                &super::roles::KEY_ROLE_CANDIDATES,
                &super::units::KEY,
            ],
        )
        .ok()?;
    let mut out = StoredSettings::default();
    for row in rows {
        let s = |k: &str| {
            row.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        match s("key").as_str() {
            SETTINGS_KEY => {
                let parsed = FlowConfig::parse(&s("value"));
                out.unreadable = parsed.is_err();
                out.config = parsed.ok();
                out.updated_by = s("updated_by");
                out.updated_at = s("updated_at");
            }
            ROLES_KEY => match parse_confirmed_roles(&s("value")) {
                Ok(m) => out.confirmed_roles.get_or_insert_default().extend(m),
                Err(e) => {
                    tracing::warn!(reason = %e, "flow: 確かめた役割を読めませんでした");
                    out.roles_unreadable = true;
                }
            },
            HOLDERS_KEY => match super::rules::parse_holders(&s("value")) {
                Ok(m) => out.confirmed_roles.get_or_insert_default().extend(m),
                Err(e) => {
                    tracing::warn!(reason = %e, "flow: 預かり役を読めませんでした");
                    out.holders_unreadable = true;
                }
            },
            super::units::KEY => {
                out.unit_members_version = s("updated_at");
                match super::units::parse_members(&s("value")) {
                    Ok(m) => {
                        out.units.extend(m.iter().map(|m| m.unit.clone()));
                        out.unit_members = m;
                    }
                    Err(e) => {
                        tracing::warn!(reason = %e, "flow: ユニットの所属を読めませんでした");
                        out.unit_members_unreadable = true;
                    }
                }
            }
            super::roles::KEY_ROLE_CANDIDATES => {
                let m: BTreeMap<String, String> =
                    serde_json::from_str(&s("value")).unwrap_or_default();
                out.units
                    .extend(m.keys().filter_map(|k| unit_of_lead(k)).map(String::from));
            }
            _ => {}
        }
    }
    Some(out)
}

/// ユニット長をまだ確かめていないユニットの知らせ (管理者にだけ出す)
pub fn unconfirmed_units(s: &StoredSettings) -> Vec<String> {
    let cfg = FlowState::effective(s);
    let labels: Vec<&str> = (cfg.rules.iter())
        .filter(|r| r.enabled && r.for_unit_leads())
        .map(|r| r.label.as_str())
        .collect();
    if labels.is_empty() {
        return vec![];
    }
    let label = labels.join("・");
    let led: HashSet<&str> = cfg
        .roles
        .iter()
        .filter(|(_, email)| !email.trim().is_empty())
        .filter_map(|(k, _)| unit_of_lead(k))
        .collect();
    let how = "担当の対応表で確かめると出ます";
    if led.is_empty() && s.units.is_empty() {
        return vec![format!("「{label}」: ユニット長が未確認です（{how}）")];
    }
    s.units
        .iter()
        .filter(|u| !led.contains(u.as_str()))
        .map(|u| format!("「{label}」: ユニット「{u}」のユニット長が未確認です（{how}）"))
        .collect()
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
        ..Default::default()
    })
}

/// 練習の見張り役が付けた「済み」の印の頭。月に 1 回の行などは、行の番号に取引の番号が入らず、
/// 練習と本物で同じになるので、残す番号のほうを全部の行で分ける
pub(crate) const PRACTICE_MARK: &str = "practice|";

impl FlowState {
    /// 「済み」の印を残すときの番号
    fn mark_key(&self, key: &str) -> String {
        if self.practice {
            format!("{PRACTICE_MARK}{key}")
        } else {
            key.to_string()
        }
    }

    /// 「済み」の印を 1 行足す。`at` は本物では実際の時刻、練習では練習の時計の時刻
    pub fn save_mark(
        &self,
        audit: &AuditDb,
        key: &str,
        by: &str,
        again: bool,
        at: DateTime<chrono::Utc>,
    ) -> Result<(), String> {
        let (key, at) = (self.mark_key(key), at.to_rfc3339());
        audit.turso().execute(
            "INSERT INTO flow_task_marks (key, marked_by, marked_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET marked_by = excluded.marked_by, marked_at = excluded.marked_at
             WHERE ?4 = '1'",
            &[&key, &by, &at, &if again { "1" } else { "0" }],
        )
    }
}

/// 「済み」を戻した印の頭。戻した印は、同じ表の同じ行の key を
/// 「undone|戻した時刻|戻した人|元の key」に書き換えて残す (済みにした人と時刻はそのまま)
const UNDONE: &str = "undone|";

/// 「済み」を戻した結果
#[derive(Debug, PartialEq, Eq)]
pub enum Undo {
    Undone,
    /// ほかの人が済みにした印なので、戻していない
    NotYours,
}

impl FlowState {
    /// 「済み」の印を戻す (1 文で書き換える)。印がもう無ければ、戻し終えたものとして扱う。
    /// `any` はその行の担当のとき: ほかの人が付けた印も戻す
    pub fn undo_mark(
        &self,
        audit: &AuditDb,
        key: &str,
        by: &str,
        any: bool,
    ) -> Result<Undo, String> {
        // 本物の口に練習の印の番号を渡されても、触らない
        if !self.practice && key.starts_with(PRACTICE_MARK) {
            return Ok(Undo::NotYours);
        }
        let key = self.mark_key(key);
        let at = chrono::Utc::now().to_rfc3339();
        let undone = format!("{UNDONE}{at}|{by}|{key}");
        audit.turso().execute(
            "UPDATE flow_task_marks SET key = ?1 WHERE key = ?2 AND (?4 = '1' OR lower(marked_by) = lower(?3))",
            &[&undone, &key, &by, &if any { "1" } else { "0" }],
        )?;
        let left = audit
            .turso()
            .query("SELECT key FROM flow_task_marks WHERE key = ?1", &[&key])?;
        Ok(if left.is_empty() {
            Undo::Undone
        } else {
            Undo::NotYours
        })
    }
}

/// 「済み」の印 1 つ
#[derive(Debug, Clone)]
pub struct Mark {
    pub key: String,
    pub by: String,
    pub at: String,
}

/// その人が済みにした最近の印と、`mine` (その人が担当の行の key) に付いた最近の印。
/// 新しい順に `limit` 件まで。練習の印は入れない
pub fn recent_marks(
    audit: &AuditDb,
    by: &str,
    mine: &[String],
    since: DateTime<chrono::Utc>,
    limit: usize,
) -> Result<Vec<Mark>, String> {
    let since = since.to_rfc3339();
    let mut rows = audit.turso().query(
        &format!(
            "SELECT key, marked_by, marked_at FROM flow_task_marks
             WHERE marked_at >= ?1 AND lower(marked_by) = lower(?2) AND substr(key, 1, 7) <> '{UNDONE}'
             AND substr(key, 1, {}) <> '{PRACTICE_MARK}'
             ORDER BY marked_at DESC, key LIMIT {limit}",
            PRACTICE_MARK.len()
        ),
        &[&since, &by],
    )?;
    for keys in mine.chunks(200) {
        let marks: Vec<String> = (2..keys.len() + 2).map(|i| format!("?{i}")).collect();
        let mut params: Vec<&dyn ToSqlTurso> = vec![&since];
        params.extend(keys.iter().map(|k| k as &dyn ToSqlTurso));
        rows.extend(audit.turso().query(
            &format!(
                "SELECT key, marked_by, marked_at FROM flow_task_marks
                 WHERE marked_at >= ?1 AND key IN ({})",
                marks.join(", ")
            ),
            &params,
        )?);
    }
    let text = |r: &HashMap<String, serde_json::Value>, k: &str| {
        r.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
    };
    let mut marks: Vec<Mark> = rows
        .iter()
        .map(|r| Mark {
            key: text(r, "key"),
            by: text(r, "marked_by"),
            at: text(r, "marked_at"),
        })
        .collect();
    marks.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.key.cmp(&b.key)));
    marks.dedup_by(|a, b| a.key == b.key);
    marks.truncate(limit);
    Ok(marks)
}

/// 起動時に周回を始める (`FLOW_ENABLED` が無ければ何もしない。HubSpot も読まない)
pub fn spawn_worker(state: Arc<crate::AppState>) {
    super::cycle_log::spawn_admin_check(state.clone());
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
        let boot = Instant::now();
        let mut gate = super::cycle_log::Gate::default();
        tokio::time::sleep(FIRST_DELAY).await;
        loop {
            let started = Instant::now();
            let now = chrono::Utc::now().with_timezone(&jst());
            flow.refresh_promises(boot.elapsed(), state.audit.as_ref())
                .await;
            // 練習の取引を無いものとして見る (練習のスイッチが切なら、そのまま)
            let seen;
            let stats = {
                let _task = crate::mem_watch::task("flow.cycle");
                let source = RecordSource::ApplicantReports;
                if flow.uses(source, state.audit.as_ref()).await {
                    let domains = state.config.allowed_domains.clone();
                    let got = super::drafts::applicant_report::read(
                        domains,
                        REPORTS_WAIT,
                        &flow.calendar(state.audit.as_ref()).await,
                    )
                    .await;
                    flow.feed(source, got);
                }
                super::feeds::feed_all(&flow, &state).await;
                flow.set_domains(&state.config.allowed_domains);
                seen = super::practice::cycle::real_only(&client, state.audit.as_ref()).await;
                flow.run_cycle(&seen, state.audit.as_ref(), now, &portal)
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
            let counting = Instant::now();
            let counted = {
                let _task = crate::mem_watch::task("flow.count_owners");
                let now = chrono::Utc::now().with_timezone(&jst());
                flow.count_owners(&seen, now).await
            };
            if counted.searches > 0 {
                tracing::info!(
                    searches = counted.searches,
                    elapsed_ms = counting.elapsed().as_millis() as u64,
                    "流れの見張り役: 担当ごとの件数を数えました"
                );
            }
            flow.log_cycle(&mut gate, state.audit.as_ref()).await;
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
            // アポが取れた商談の下調べを、人が開く前に作っておく (裏で走らせ、周回は待たない)
            super::drafts::meeting_prep::prewarm::kick(&state);
            // 練習の取引の、途中の引き渡しを続ける (練習のスイッチが切なら何も読まない)
            super::practice::handover::kick(&state);
            let wait = Duration::from_secs(snap.cadence_minutes.max(5) as u64 * 60);
            // 起動の直後: 次の周回を待たずに、起動から 5 分たった所で議事の約束の元を読む
            let boot_wait = PROMISES_BOOT_WAIT.saturating_sub(boot.elapsed());
            if !boot_wait.is_zero() {
                tokio::time::sleep(boot_wait).await;
                flow.refresh_promises(boot.elapsed(), state.audit.as_ref())
                    .await;
            }
            tokio::time::sleep(wait.saturating_sub(started.elapsed())).await;
        }
    });
    true
}
