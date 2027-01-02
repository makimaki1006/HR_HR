//! 決まりの表の型・形の検査・ステージ名を ID に直す処理。
//!
//! 既定は `default_rules.json`。管理者が保存した上書き (`flow_settings`) は同じ形で読む。
//! 期限の日数・条件・文面・担当の割り当ては、どれもこの表で変えられる (コードを直さない)。
//!
//! 決まりの種類は 3 つ:
//! - `in_stage`: 今ステージ S にいて、入ってから N 営業日を過ぎた (または入った当日から) → やること。S から出たら消える
//! - `date_offset`: 日付の項目 P から N 日前／後 → やること。条件が崩れたら消える
//! - `calendar`: 月の第 n 営業日・毎週の曜日 → 役割にやること。人が「済み」を押すと、その回は消える
//!
//! ステージは「パイプライン ID ＋ ステージの表示名」で書く (ID を書いてもよい)。HubSpot のパイプライン定義で
//! ID に直し、名前が見つからない決まりは止めて `problems` に出す ([`resolve`])。

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// 既定の決まりの表 (値はすべて仮)。
pub const DEFAULT_RULES_JSON: &str = include_str!("default_rules.json");

/// 役割の名前 (この 9 つだけ。書き間違いを検査で止めるため)。
pub const KNOWN_ROLES: [&str; 9] = [
    "事業部長",
    "マネージャー",
    "SV",
    "業務管理部",
    "経理",
    "管理",
    "ユニット長",
    FIRST_CONTACT,
    HOLDER,
];

/// 応募の一次対応をする人 (D245)。何人でも選べる役割で、役割 → メールの表では
/// 「一次対応の担当:メール」を鍵にする (1 人に 1 行)
pub const FIRST_CONTACT: &str = "一次対応の担当";

/// 配る前のリストを持つ人 (D287)。何人でも選べる (鍵の形は [`FIRST_CONTACT`] と同じ)。
/// 「まだ架電していない取引」の数え方の印だけで、「やること」の受け取り手にはしない。
/// 保存は、ほかの確かめた役割とは別の鍵 (`worker::HOLDERS_KEY`)。この役割を知らない前の版は、
/// 知らない役割が 1 つでも混じると全部を読めないものとするので、`roles`・`config` には書かない
pub const HOLDER: &str = "預かり役";

/// 何人でも選べる役割か (表の鍵の後ろは、その人のメール)
pub fn is_many(role: &str) -> bool {
    [FIRST_CONTACT, HOLDER].contains(&role)
}

/// 「やること」の担当にできる役割か
fn can_receive(role: &str) -> bool {
    KNOWN_ROLES.contains(&role) && role != HOLDER
}

/// ユニットごとに 1 人の役割。役割 → メールの表では「ユニット長:ユニットの名前」を鍵にする ([`role_key`])。
/// ほかの役割は役割ごとに 1 人
pub const UNIT_LEAD: &str = "ユニット長";
/// ユニット長が確かまるまでの、仮のユニットの名前 ([`Rule::one_team_until_leads`])
pub const PROVISIONAL_UNIT: &str = "仮の1チーム";

/// 役割 → メールの表の鍵 (ユニット長はユニットの名前、何人でも選べる役割はその人のメールを `unit` に入れる)
pub fn role_key(role: &str, unit: &str) -> String {
    if is_many(role) {
        format!("{role}:{}", unit.trim().to_ascii_lowercase())
    } else if role == UNIT_LEAD {
        format!("{role}:{}", unit.trim())
    } else {
        role.to_string()
    }
}

/// 人に見せる役割の名前
pub fn role_label(role: &str, unit: &str) -> String {
    if role == UNIT_LEAD && !unit.trim().is_empty() {
        format!("{role}（{}）", unit.trim())
    } else {
        role.to_string()
    }
}

/// 表の鍵を (役割, ユニット) に分ける
pub fn split_role_key(key: &str) -> (&str, &str) {
    match key.split_once(':') {
        Some((UNIT_LEAD, unit)) => (UNIT_LEAD, unit),
        Some((role, email)) if is_many(role) => (role, email),
        _ => (key, ""),
    }
}

/// 使える鍵か (ユニット長にはユニットの名前、何人でも選べる役割にはメールが要る)
pub fn known_role_key(key: &str) -> bool {
    let (role, unit) = split_role_key(key);
    KNOWN_ROLES.contains(&role)
        && (!(role == UNIT_LEAD || is_many(role)) || !unit.trim().is_empty())
}

/// ユニット長の鍵なら、ユニットの名前 (ほかの役割の鍵の後ろは、ユニットとして読まない)
pub fn unit_of_lead(key: &str) -> Option<&str> {
    let (role, unit) = split_role_key(key);
    let unit = unit.trim();
    (role == UNIT_LEAD && !unit.is_empty()).then_some(unit)
}

/// 何人でも選べる役割の人のメール (小文字・メールの順・重なりなし)
pub fn people_of_role(roles: &BTreeMap<String, String>, role: &str) -> Vec<String> {
    let found: BTreeSet<String> = (roles.iter())
        .filter(|(k, _)| split_role_key(k).0 == role)
        .map(|(_, e)| e.trim().to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    found.into_iter().collect()
}

/// `daily_limit` の上限 (行を開いて並べる件数と同じ)
const SHOWN_LIMIT: u32 = super::members::SHOWN as u32;

const DEFAULT_CADENCE_MINUTES: u32 = 15;
const DEFAULT_LOOKBACK_DAYS: u32 = 90;

fn d_cadence() -> u32 {
    DEFAULT_CADENCE_MINUTES
}
fn d_lookback() -> u32 {
    DEFAULT_LOOKBACK_DAYS
}
fn d_gap_days() -> u32 {
    30
}
fn d_true() -> bool {
    true
}

/// 決まりの表と設定の全体。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowConfig {
    /// 人が読む説明 (判定には使わない)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// 周回の間隔 (分)
    #[serde(default = "d_cadence")]
    pub cadence_minutes: u32,
    /// 「何日前までの始まりを見るか」の既定 (決まりごとに `lookback_days` で変えられる)。範囲の外は数だけ出す
    #[serde(default = "d_lookback")]
    pub lookback_days: u32,
    /// 担当が決まらないときに出す先。空なら担当なし (`assignee_email` が null) で出す。
    /// 環境変数 `FLOW_FALLBACK_EMAIL` があればそちらを使う (公開リポジトリに社員のアドレスを書かないため)
    #[serde(default)]
    pub fallback_email: String,
    /// 休みの日 (土日のほか)。`YYYY-MM-DD` はその日だけ、`MM-DD` は毎年
    #[serde(default)]
    pub holidays: Vec<String>,
    /// 役割 → メール (オーナーが確かめた対応)。空・無い役割は候補、それも無ければ fallback に出す
    #[serde(default)]
    pub roles: BTreeMap<String, String>,
    /// 役割 → メールの候補 (組織の対応表 (3-2) から作る。画面の表示だけに使い、`assignee_source = "candidate"`)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub role_candidates: BTreeMap<String, String>,
    /// 架電禁止のステージ (営業の先として案を出さない取引)。保存された表に無ければ既定の表のもの
    #[serde(default = "d_no_call_stages")]
    pub no_call_stages: Vec<NoCallStage>,
    /// 動かし始める日。これより前に始まっていた「やること」は、担当ごと・決まりごとに
    /// 「前から残っているもの」に畳み、期限切れに数えない (`FlowTasksResponse::carried`)。空なら畳まない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub go_live_date: Option<NaiveDate>,
    pub rules: Vec<Rule>,
}

/// 架電禁止のステージ 1 つ。判定は ID、名前は人が読むためと、画面に出す理由に使う
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoCallStage {
    pub stage: String,
    pub stage_id: String,
}

/// 前に保存された表 (この欄が無い) でも、架電禁止を見落とさない
fn d_no_call_stages() -> Vec<NoCallStage> {
    FlowConfig::default_rules().no_call_stages
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    #[default]
    InStage,
    DateOffset,
    Calendar,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    #[default]
    Deal,
    Applicant,
}

impl ObjectKind {
    /// HubSpot の Search の対象
    pub fn api_name(self) -> &'static str {
        match self {
            ObjectKind::Deal => "deals",
            ObjectKind::Applicant => "0-421",
        }
    }
    pub fn pipeline_property(self) -> &'static str {
        match self {
            ObjectKind::Deal => "pipeline",
            ObjectKind::Applicant => "hs_pipeline",
        }
    }
    pub fn stage_property(self) -> &'static str {
        match self {
            ObjectKind::Deal => "dealstage",
            ObjectKind::Applicant => "hs_pipeline_stage",
        }
    }
    pub fn created_property(self) -> &'static str {
        match self {
            ObjectKind::Deal => "createdate",
            ObjectKind::Applicant => "hs_createdate",
        }
    }
    /// 取引名 (応募は名前を読まない)
    pub fn title_property(self) -> Option<&'static str> {
        match self {
            ObjectKind::Deal => Some("dealname"),
            ObjectKind::Applicant => None,
        }
    }
}

/// ステージ。`stage` (表示名) か `stage_id` のどちらかを書く。両方あれば ID を使う
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageRef {
    pub pipeline: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stage: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stage_id: String,
    /// 後から足したステージ。HubSpot に見つからなければ、決まりごと止めずにこのステージだけを外して知らせる (D203)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

/// 条件。全部が成り立つ間だけ「やること」が出る (崩れたら消える)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    /// 項目が空
    Empty { property: String },
    /// 項目が空でない
    NotEmpty { property: String },
    /// 日付の項目が空か、今のステージに入った日より前 (前の商談の日が残っているだけ)
    EmptyOrBeforeStage { property: String },
    /// 項目がこの値
    Eq { property: String, value: String },
    /// 項目がこのどれか
    In {
        property: String,
        values: Vec<String>,
    },
    /// 2 つの項目が同じ値 (どちらかが空なら成り立たない)。例: 取引の担当 = アポ獲得者
    /// `unless_teams` を書くと、`property` の担当者がそのチームにも入っていれば成り立たない (D243)
    SameAs {
        property: String,
        other: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unless_teams: Vec<String>,
    },
    /// 日付の項目が今日より前でない (空は成り立つ)。例: 商談日が過ぎたら消える。
    /// `business_days` を書くと「その日の n 営業日後より前」(例: 契約開始日の 3 営業日後まで出し続ける)
    DateNotPassed {
        property: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        business_days: Option<u32>,
    },
    /// 日付の項目が今日より前 (空は成り立つ)。例: 先の予定 (再架電日など) が今日以降に入っていれば出さない (D198)
    DatePassed { property: String },
    /// 日付の項目が空か、決まったステージ (`stage_ids`) では今日より前。Search でも絞る。
    /// 例: 止めている先の見直し。ターゲット外は、次の日付が過ぎていても数える (D260)
    EmptyOrPassedIn {
        property: String,
        stage_ids: Vec<String>,
    },
    /// 決まったステージ (`stage_ids`) では、項目のどれかに値がある。ほかのステージではいつも成り立つ。Search でも絞る。
    /// 例: リクロジエージェントの「未済」は、もう電話したものだけを見直しに入れる (まだの分は J04。D264)
    FilledIn {
        stage_ids: Vec<String>,
        properties: Vec<String>,
    },
    /// 日時の項目が始まりより後でない (空は成り立つ)。例: 始まりより後に架電したら消える。
    /// `before_start_days` を書くと、始まりの n 日前と比べる (例: J11b は J11 の始まりと同じ日で、架電を済んだとみなす)
    NotAfterStart {
        property: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_start_days: Option<u32>,
    },
    /// 日付の元 (`date`。ずらす前の日) が、今のステージに入った日の `days` 日後以降 (どちらかが空なら成り立たない)。
    /// 例: 失注の 90 日目以降に電話した取引だけ。それより前の電話は、90 日目に J11 に出る (D265)
    DaysAfterStage { days: u32 },
    /// 同じ会社に、始まりの元の日 (解約) より後に作られた取引が無い。読み取り側が調べて渡す
    NoNewerCompanyDeal,
    /// 2 つの日付の項目が同じ日でない (どちらかが空なら成り立つ)。例: 確かめた商談の日 = 今の商談日 なら消える。
    /// 商談日が変われば、前の確認は効かなくなる
    NotSameDay { property: String, other: String },
    /// `stage_ids` にいる取引は、動かし始める日以降に今のステージに入り、`property` (HR_HR の記録) が空の間だけ
    /// 成り立つ。ほかのステージの取引はいつも成り立つ。記録を読めない間は、読み取り側が `stage_ids` の取引を外す
    UnrecordedSinceGoLive {
        property: String,
        stage_ids: Vec<String>,
    },
    /// この契約がキャンセルになっていない。キャンセルとみなすのは、同じ会社・同じ契約開始日の `pipeline` (計上) の
    /// 取引のうち、一番新しいものが `stage_ids` (キャンセル) にいて、キャンセルの数がそのほかの数以上のとき。
    /// 読み取り側が調べて渡す (調べられなければ成り立つ)
    ContractNotCancelled {
        pipeline: String,
        stage_ids: Vec<String>,
    },
    /// 同じ会社に、この契約より後に始まる取引が `pipelines` に無い (`not_stage_ids` のものは数えない)。
    /// 読み取り側が調べて渡す (調べられなければ出さず、件数を `problems` に出す)
    NoNextContract {
        pipelines: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        not_stage_ids: Vec<String>,
    },
    /// 同じ会社で続いている契約の、次の契約か (`renewal: true` なら続きの契約だけ、`false` なら続きでない契約だけ。D167)。
    /// 続きとみなすのは、同じ会社の `pipeline` の取引のうち、`ended_stage_ids` (解約済) でないもののどれかが、
    /// この契約の始まりの前の `gap_days` 日以内に満了しているとき (D178・D228)。満了が空・この契約の始まりの日より前に
    /// 満了していないものは続きとみなさない。`not_stage_ids` (オプション) は数えない。
    /// 読み取り側が調べて渡す。調べられなければ続きでないとみなす (新しいお客様の行を落とさない)
    Renewal {
        renewal: bool,
        pipeline: String,
        ended_stage_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        not_stage_ids: Vec<String>,
        /// 前の契約の満了から何日以内に始まれば続きとみなすか (仮。1 = 満了の翌日だけ)
        #[serde(default = "d_gap_days")]
        gap_days: u32,
        /// 契約種別 ([`CONTRACT_TYPE`]) がこのどれかなら、日数によらず新しい契約とする
        /// (同じ会社の別の拠点など。D251)。種別が空なら日数だけで見る
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        new_types: Vec<String>,
        /// 契約種別がこのどれかなら、前の契約が見つからなくても続きの契約とする (D254)
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        renewal_types: Vec<String>,
    },
    /// 2 つの日付の項目 (始まり `property` と終わり `other`) の間が `days` 日より長い
    /// (どちらかが空・読めなければ成り立つ)。例: 120 日以下の短い契約には満了 90 日前の材料集めを出さない (D139)
    SpanLongerThan {
        property: String,
        other: String,
        days: u32,
    },
    /// 日付の項目の `days` 日後が今日以前 (空・読めなければ成り立つ)。例: 契約開始から 14 日たつまで継続 MTG を出さない (D139)。
    /// 出す日・期限・「前から残っているもの」の判定は、元の始まりとこの日の遅い方から決める。
    /// `unless_after` の日付より後の日付 (契約開始が満了より後などの入力の誤り) は、分からないとして待たない
    DaysPassedSince {
        property: String,
        days: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unless_after: Option<String>,
    },
    /// `stage_ids` にいない取引は、日付の項目の `business_days` 営業日後まで出さない (始まり・期限もその日から)。
    /// `stage_ids` にいる取引はいつも成り立つ。日付が空・読めなければ成り立つ。
    /// 例: 継続のヨミの契約は満了 14 日前から、ほかの契約は満了日の翌営業日から「続け方を決める」を出す (D153・D174)
    WaitUnlessStage {
        property: String,
        business_days: u32,
        stage_ids: Vec<String>,
    },
    /// 始まりの日 (日本時間) に作られたメモが取引にある。読み取り側が、始まりの日が今日の取引だけ調べて渡す
    /// (調べられなかったら読み取りごと失敗にし、次の周回でやり直す)。例: 商談の日に商談メモが付いた
    NoteOnStartDay,
    /// この取引に関連する取引に、計上のパイプラインの取引が無い。読み取り側が調べて渡す
    /// (調べられなかった取引は成り立たないとみなし、出さない)
    NoBookingDeal,
    /// 「再契約の先」の一覧と同じ決まりで外れない: この取引と同じ会社のほかの取引が架電禁止・担当者ブロック・着信拒否でなく、
    /// 同じ会社の契約が続いておらず、解約のあとに同じ会社の取引ができていない (D150)。周回が同じ関数で調べて渡す。
    /// まだ確かめていない・確かめられなかった取引は出さない (件数を `problems` に出す)
    /// `company_soft` が真なら、同じ会社の別の取引の「本部一括」「リスト被り」だけでは外さず、理由を添えて出す (D272)
    WinbackClear {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        company_soft: bool,
    },
    /// 架電禁止・ブロックの理由、架電禁止先の印、架電禁止のステージが、この取引にも、同じ会社のほかの取引にも無い (D202)。
    /// `company_note` が真なら、同じ会社のほかの取引だけに付いているときは外さず、かける前に確かめるよう添える。
    /// 確かめ方は [`Condition::WinbackClear`] と同じ関数。まだ確かめていない・確かめられなかった取引は出さない
    NoCallClear {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        company_note: bool,
    },
    /// 担当者を選ぶ項目の人が、HubSpot のこのチームのどれかにいる
    OwnerInTeam {
        property: String,
        teams: Vec<String>,
        /// このチームにも入っている人は数えない (FS と BPO を兼ねる人は、受け渡しでは FS とみなす。D243)
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unless_teams: Vec<String>,
    },
    /// 中の条件のどれかが成り立つ。中に書けるのは、今いる所の条件 (空・値・同じ・チーム) だけ
    AnyOf { conditions: Vec<Condition> },
    /// 中の条件のどれも成り立たない。中に書けるのは `any_of` と同じ
    NoneOf { conditions: Vec<Condition> },
}

impl Condition {
    pub fn property(&self) -> Option<&str> {
        match self {
            Condition::Empty { property }
            | Condition::NotEmpty { property }
            | Condition::EmptyOrBeforeStage { property }
            | Condition::Eq { property, .. }
            | Condition::In { property, .. }
            | Condition::SameAs { property, .. }
            | Condition::NotSameDay { property, .. }
            | Condition::UnrecordedSinceGoLive { property, .. }
            | Condition::DateNotPassed { property, .. }
            | Condition::DatePassed { property }
            | Condition::EmptyOrPassedIn { property, .. }
            | Condition::NotAfterStart { property, .. }
            | Condition::SpanLongerThan { property, .. }
            | Condition::DaysPassedSince { property, .. }
            | Condition::WaitUnlessStage { property, .. }
            | Condition::OwnerInTeam { property, .. } => Some(property),
            Condition::DaysAfterStage { .. }
            | Condition::NoNewerCompanyDeal
            | Condition::ContractNotCancelled { .. }
            | Condition::NoNextContract { .. }
            | Condition::Renewal { .. }
            | Condition::NoBookingDeal
            | Condition::NoteOnStartDay
            | Condition::WinbackClear { .. }
            | Condition::NoCallClear { .. }
            | Condition::FilledIn { .. }
            | Condition::AnyOf { .. }
            | Condition::NoneOf { .. } => None,
        }
    }

    /// 読む項目 (2 つ目の項目・中の条件も含む)
    pub fn properties(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self.property().into_iter().collect();
        match self {
            Condition::FilledIn { properties, .. } => {
                out.extend(properties.iter().map(String::as_str))
            }
            Condition::SameAs { other, .. }
            | Condition::NotSameDay { other, .. }
            | Condition::SpanLongerThan { other, .. } => out.push(other),
            Condition::DaysPassedSince {
                unless_after: Some(other),
                ..
            } => out.push(other),
            // 一覧と同じ判定に、この取引の架電禁止の項目と解約に入った時刻を使う
            Condition::WinbackClear { .. } | Condition::NoCallClear { .. } => out.extend([
                "bpo_3",
                "bpo_4",
                "forbidden_destination_of_call",
                CURRENT_STAGE_ENTERED,
            ]),
            Condition::ContractNotCancelled { .. } | Condition::NoNextContract { .. } => {
                out.push(CONTRACT_START)
            }
            Condition::Renewal {
                new_types,
                renewal_types,
                ..
            } => {
                out.push(CONTRACT_START);
                if !(new_types.is_empty() && renewal_types.is_empty()) {
                    out.push(CONTRACT_TYPE);
                }
            }
            Condition::AnyOf { conditions } | Condition::NoneOf { conditions } => {
                for c in conditions {
                    out.extend(c.properties());
                }
            }
            _ => {}
        }
        out
    }

    /// 同じ会社の取引を調べて判定する条件か
    pub fn needs_company_deals(&self) -> bool {
        matches!(
            self,
            Condition::ContractNotCancelled { .. }
                | Condition::NoNextContract { .. }
                | Condition::Renewal { .. }
        )
    }

    /// 同じ会社のほかの取引から「別の契約がある」を見分ける条件か (取引の多い会社では使わない。D134)
    pub fn uses_other_contracts(&self) -> bool {
        self.needs_company_deals() || matches!(self, Condition::NoNewerCompanyDeal)
    }

    /// 始まりが決まる前に見られる (今いる所の) 条件か
    fn is_scope(&self) -> bool {
        matches!(
            self,
            Condition::Empty { .. }
                | Condition::NotEmpty { .. }
                | Condition::Eq { .. }
                | Condition::In { .. }
                | Condition::SameAs { .. }
                | Condition::OwnerInTeam { .. }
        )
    }
}

/// `date_offset` の元の日。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
pub enum DateSource {
    /// 日付・日時の項目
    Property { property: String },
    /// 今のステージに入った日 ([`CURRENT_STAGE_ENTERED`])。`stages` か `pipelines` で今いる所を絞って使う
    CurrentStageEntered,
    /// 次の予定の日 (`next` の一番新しい日)。空か、今のステージに入る前の古い日なら予定は無いとみなし、
    /// 最後の動き (`idle` と今のステージに入った日の新しい方) から `idle_days` 日後。
    /// 日付では絞って読めないので、`stages` にいる取引を全部読む
    NextAction {
        next: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        idle: Vec<String>,
        #[serde(default)]
        idle_days: u32,
    },
    /// 前の MTG の日 (D238)。契約の始まり (`start`) と、その後の MTG の記録・今のステージに入った日から決める
    /// (決め方は `detect::last_mtg_day`)。日付では絞って読めないので、`stages` にいる取引を全部読む
    LastMtg { start: String },
    /// 日付の項目のうち一番新しい日 (最後の電話の日など)。どれも空なら無し。どれかの項目が窓に入る取引を読む (D271)
    LatestOf { properties: Vec<String> },
}

/// 契約開始日 (同じ会社の取引と、契約どうしを照らす)
pub const CONTRACT_START: &str = "contract_start_date";
/// 契約種別 (新規契約・継続契約など)
pub const CONTRACT_TYPE: &str = "contract_type";
/// 契約満了日
pub const CONTRACT_END: &str = "contract_expiration_date";

/// 今のステージに入った日時の項目。ステージごとの `hs_v2_date_entered_<ステージ>` は、
/// HubSpot でステージの日付の計算をしていないステージには無い (無い項目を検索の条件に入れると検索ごと断られる)。
/// 「いまそのステージにいる」決まりでは、どちらも同じ日を指す
pub const CURRENT_STAGE_ENTERED: &str = "hs_v2_date_entered_current_stage";

/// 元の日からのずれ。`business` なら営業日で数える (前営業日 = -1)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offset {
    pub days: i32,
    #[serde(default)]
    pub business: bool,
}

/// 期限。出た日から `business_days` 営業日後 (0 = 当日)。`month_end` ならその月の最後の営業日
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Due {
    #[serde(default)]
    pub business_days: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub month_end: bool,
    /// 期限にする日付の項目 (契約開始日など)。空の記録は `business_days` で数える
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    /// 月の決まった日にまとめてする仕事 (計上など。D221)。出す日と期限を、その月の日で決める
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month_window: Option<MonthWindow>,
}

/// 月の `from_day` 日から出し、`until_day` 日 (その日が無い月は月末) までの最後の営業日を期限にする。
/// 期限より後に始まったものは、始まった日から出し、翌営業日を期限にする
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonthWindow {
    pub from_day: u32,
    pub until_day: u32,
}

/// 担当の決め方。上から順に試し、決まらなければ fallback。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Assignee {
    /// 取引の担当者を選ぶ項目 (`hubspot_owner_id`・`consultant`・`bpo_26`)
    OwnerProperty(String),
    /// 役割 (`roles` の表でメールに直す)
    Role(String),
    /// 上の担当の項目の人が退職した・空のときだけ使う役割 (D193)。確かめた役割の人だけに出し、
    /// 行に「担当が退職・空のため」と書く。役割が確かめられていなければ使わず、次の決め方 (最後は fallback) へ進む
    Instead(String),
    /// `pipeline` の取引で条件が全部成り立つ間だけ使う役割 (D231)。やることに `note` を添える。
    /// 成り立つのに役割が決まっていなければ、次の決め方へは進まず fallback に出す
    RoleWhile(RoleWhile),
}

/// [`Assignee::RoleWhile`] の中身
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleWhile {
    pub role: String,
    pub pipeline: String,
    /// 空・値・同じ・チームの条件と、そのどれか (any_of) だけ
    pub conditions: Vec<Condition>,
    pub note: String,
}

/// 集計の決まり (1 件ずつでなく、まとめて 1 件の「やること」にする)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aggregate {
    /// 担当ごと (`assignee` の最初の `owner_property` の値で分ける)。記録は読まず、担当者 1 人ずつ Search の total で数える
    Owner,
    /// 担当ごとに 1 行にまとめる (記録は普通に読み、判定してから担当で分ける)。件数の多い決まり用
    OwnerRows,
    /// 配る前の預かり: `holding.from` の担当ごとの件数のうち、預かり役の人の分を 1 行ずつ出す
    /// (HubSpot は読まない)。その人の分は `from` の決まりから外す
    Holding,
    /// 全部で 1 行。記録は読まず Search の total だけで数える (数千件ある決まり用。数え方は [`Self::Owner`] と同じく周回の外)
    CountTotal,
    /// 担当で分けず、全部で 1 行 (記録は普通に読む)。役割の人が件数だけを見る決まり用
    Total,
    /// 取引の担当のユニットの、ユニット長ごとに 1 行 (記録は普通に読む。[`super::unit_rows::attend_rows`])
    UnitLead,
    /// 取り込み名ごと (`hs_object_source_detail_1`。末尾の「 (31-40)」は外す)
    ImportName,
}

/// 件数だけを出す行 (`count_total` と、`old_rows` の全部で 1 行) の、古い分を数えない線 (D273)。
/// 最後の動き = `properties` の日付のうち一番新しいもの。どれも空なら、決まりの始まりの日
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaleSpec {
    /// 最後の動きがこの月数より前なら数えない (ちょうどその日は数える)
    pub months: u32,
    pub properties: Vec<String>,
    /// この日付 (人が入れた、かけ直す日など) も線の日以降なら、最後の動きが古くても数える
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_if_recent: Option<String>,
}

impl StaleSpec {
    /// 数える一番古い日
    pub fn line(&self, today: NaiveDate) -> NaiveDate {
        (today.checked_sub_months(chrono::Months::new(self.months))).unwrap_or(today)
    }

    /// 画面に出す期間の言い方
    pub fn span(&self) -> String {
        match self.months {
            6 => "半年".into(),
            m if m % 12 == 0 => format!("{} 年", m / 12),
            m => format!("{m} か月"),
        }
    }
}

/// 記録を HubSpot の Search で読まず、HR_HR の中の計算から受け取る決まり
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordSource {
    /// 報告の記録が見つからない応募がある取引 (案件管理の「応募の報告」と同じ計算)。
    /// 始まりの項目は [`UNREPORTED_SINCE`] (記録が見つからない応募のうち、一番古い応募の日)
    ApplicantReports,
    /// 運用中なのに掲載中の求人が 0 件の取引。始まりは、最後の求人の掲載が終わった日
    ZeroLive,
    /// 掲載中の求人があるのに 7 日応募が無い取引。始まりは、その週の回の日 (金曜)
    QuietWeek,
    /// 次の MTG の予定日が分かる取引。始まりは、予定日の 2 営業日前
    NextMtg,
    /// 締結した申込書が見つかった商談の取引。始まりは、締結の日時
    OrderReturned,
    /// MTG があった取引 (今日の予定か、録画・開催の記録)。始まりは、MTG の日 (D216)
    MtgDone,
    /// 求人が公開中になったのに、まだ顧客に知らせていない取引。始まりは、一番古い公開の日 (D217)
    NewLive,
    /// 議事の「顧客の約束」が期限を過ぎた取引。始まりは、催促する日 (期限の翌営業日。D218)
    CustomerHomework,
    /// 入金の期日を過ぎた請求 (業務管理部と CS で 1 つずつ)。始まりは、期日
    OverduePayments,
    /// 「着金待ち」のまま支払期日を過ぎた債権 (件数で 1 つ。[`super::receivables`])。始まりは、期日
    WaitingReceivables,
    /// FS と BPO の両方に配られた会社 (件数で 1 つ)。始まりは、数えた日
    DuplicateCompanies,
    /// 再架電日が 30 日以内に来て、まだかけていない取引 (D247。[`super::recall`])。担当ごとに、新しい順に
    /// `daily_limit` 件まで。この決まりのステージと条件で HubSpot を読み、下の 2 つの決まりにも分ける
    RecallDue,
    /// 再架電日のあとに電話した記録があるのに、再架電日が古いままの取引 (担当ごとの件数)
    RecallCalled,
    /// 再架電日が 30 日より前で、まだかけていない取引 (全部で 1 行)
    RecallOld,
    /// 契約のキャンセルの相談から作る行 (D286。[`super::cancel`])。始まりは、前の段が済んだ日時。
    /// CS マネージャーの承認待ち
    CancelManager,
    /// 事業部長の承認待ち (返金があるときだけ)
    CancelHead,
    /// 解除合意書をまだ送っていない
    CancelDoc,
    /// 合意書を送って 5 営業日、返っていない
    CancelReply,
    /// 合意書が返ったのに、計上にキャンセルの取引が無い
    CancelBook,
    /// キャンセル計上済なのに、返金していない
    CancelRefund,
    /// キャンセル計上済なのに、納品管理が続いている
    CancelClose,
}

/// [`RecordSource::ApplicantReports`] の始まりの項目
pub const UNREPORTED_SINCE: &str = "unreported_since";
/// [`RecordSource::ApplicantReports`] の、一番新しい応募を出す日 (応募の日の 1 営業日後)。
/// 「前から残っているもの」に畳むかを、これで決める (D210)
pub const NEWEST_REPORT_ON: &str = "newest_report_on";

/// 契約のキャンセルの相談から作る行の、始まりの項目
const CANCEL_STEP_ON: &str = "cancel_step_on";

impl RecordSource {
    /// 再架電日が来た取引を分けた決まりか (D247)
    pub fn is_recall(self) -> bool {
        matches!(self, Self::RecallDue | Self::RecallCalled | Self::RecallOld)
    }

    /// 契約のキャンセルの相談から作る決まりか (D286)
    pub fn is_cancel(self) -> bool {
        self.start_property() == CANCEL_STEP_ON
    }

    /// 渡す記録の、始まりの項目の名前 (決まりの表の `start_property`)
    pub fn start_property(self) -> &'static str {
        match self {
            Self::ApplicantReports => UNREPORTED_SINCE,
            Self::ZeroLive => "live_ended_on",
            Self::QuietWeek => "quiet_week_on",
            Self::NextMtg => "mtg_prepare_on",
            Self::MtgDone => "mtg_done_on",
            Self::NewLive => "new_live_on",
            Self::CustomerHomework => "homework_remind_on",
            Self::OrderReturned => "order_signed_at",
            Self::OverduePayments => "payment_due_on",
            Self::WaitingReceivables => "receivable_due_on",
            Self::DuplicateCompanies => "counted_on",
            Self::RecallDue | Self::RecallCalled | Self::RecallOld => "risuto_saikadennbi",
            Self::CancelManager
            | Self::CancelHead
            | Self::CancelDoc
            | Self::CancelReply
            | Self::CancelBook
            | Self::CancelRefund
            | Self::CancelClose => CANCEL_STEP_ON,
        }
    }
}

fn d_holding_threshold() -> u32 {
    1000
}

/// 配る前の預かり (`aggregate: "holding"`) の決め方
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldingSpec {
    /// 件数をもらう決まり (担当ごとの件数 `aggregate: "owner"` の決まり)
    pub from: String,
    /// 預かり役 ([`HOLDER`]) を 1 人も使えない間だけ、この件数以上を持つ人を仮に預かりと見る (D287)
    #[serde(default = "d_holding_threshold")]
    pub threshold: u32,
    /// 人ごとに分けず、配る人の 1 回の作業として 1 行にする (D248)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_row: bool,
}

impl Default for HoldingSpec {
    fn default() -> Self {
        Self {
            from: String::new(),
            threshold: d_holding_threshold(),
            one_row: false,
        }
    }
}

/// 暦の決まりの回
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CalendarSpec {
    /// 月の第 n 営業日
    MonthlyBusinessDay(u32),
    /// 月の最後の営業日の n 営業日前 (0 = 最後の営業日)
    BeforeMonthEnd(u32),
    /// 月の最後の営業日 (`"monthly_last_business_day"`)
    MonthlyLastBusinessDay,
    /// 毎週この曜日 (mon〜sun。休みならその後の営業日)
    Weekly(String),
    /// 毎営業日 (`"every_business_day"`)
    EveryBusinessDay,
}

/// 決まり 1 行。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// 決まりID (つなぎ目の番号。"J15b" のように枝を付けてよい)
    pub id: String,
    /// 人が読む説明 (元の決まり・仮の印)。判定には使わない
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// 見出し (`junction_label`)
    pub label: String,
    /// 前の工程の名前
    pub step_from: String,
    /// やることの文面
    pub action: String,
    #[serde(default = "d_true")]
    pub enabled: bool,
    /// 行は出さず、当てはまる件数だけを知らせる (始めるかを決めるまで。D203)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub count_only: bool,
    pub kind: RuleKind,
    #[serde(default)]
    pub object: ObjectKind,
    /// 記録を HR_HR の中の計算から受け取る (無ければ HubSpot の Search で読む)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<RecordSource>,
    /// この決まり (計算から受け取る決まりの ID) に記録がある取引は、ここでは出さない
    /// (予定日の分かる取引の J22d と、分からない取引の J22 を重ねない)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless_rule: Option<String>,
    /// 計算から受け取る (`source` のある) この決まりの行が「済み」になった取引だけに出す (D170)。
    /// 元の計算から消えても、取引が `stages` を出るまで残す (D182)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_done: Option<String>,
    /// 今いるステージ (どれか)。`in_stage` では始まりの印、`date_offset` では「ここから出たら消える」
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<StageRef>,
    /// 今このステージなら出さない
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_stages: Vec<StageRef>,
    /// 今いるパイプライン (どれか)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pipelines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<Condition>,
    /// `in_stage` の始まりを、ステージに入った時刻でなくこの項目にする (例: 取り込みは作成日)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_property: Option<String>,
    /// 始まりの項目が空のときに使う項目 (例: 応募のステージに入った時刻が無いときの作成日)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_fallback_property: Option<String>,
    /// この項目に今の値が入った日を、始まりと期限の下限にする (取引の `in_stage` だけ)。
    /// 例: ステージに入った後で CS の担当が決まった取引は、決まった日から期限を数える (D169)。変更の履歴を読んで決める
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_when_set: Option<String>,
    /// `date_offset` の元の日
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<DateSource>,
    /// `date_offset` の元の日からのずれ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<Offset>,
    /// `date_offset` の日を「〜まで」の期限とみなし、その n 営業日前から出す (D232・D233)。期限の日が休みなら、
    /// 前の営業日に寄せる
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_business_days: Option<u32>,
    /// 始まりからこの営業日を過ぎてから出す (0 = 始まりの日から)
    #[serde(default)]
    pub show_after_business_days: u32,
    /// 出すのは毎週この曜日から (mon〜sun。休みならその後の営業日)。まとめた行が日ごとに増えないように
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_on: Option<String>,
    #[serde(default)]
    pub due: Due,
    #[serde(default)]
    pub assignee: Vec<Assignee>,
    /// 人が「済み」を押せる
    #[serde(default)]
    pub can_mark_done: bool,
    /// 「済み」にしても条件に合ったまま (動いていない) なら、日がたってもう一度出す (D191)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo_after_done: Option<RedoSpec>,
    /// 何日前までの始まりを見るか (無ければ全体の `lookback_days`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookback_days: Option<u32>,
    /// 範囲より前の分の件数を、条件も見て数える (D192)。Search の total だけでは数えられない条件
    /// (HR_HR の記録・同じ会社の取引・元の行の「済み」) を持つ決まり用で、範囲より前の記録も 6 時間おきに読む
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub count_old: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<Aggregate>,
    /// `aggregate: "holding"` の決め方
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holding: Option<HoldingSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarSpec>,
    /// この決まりを読み直す間隔 (分)。無ければ周回ごと。重い集計の読み取りを間引く
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_minutes: Option<u32>,
    /// 1 日 1 回、日本時間のこの時刻 (`HH:MM`) を過ぎた最初の周回で読む (起動して一度も読んでいなければすぐ読む)。
    /// 期限が営業日で数える決まりの検索を朝に寄せる。`refresh_minutes` とは一緒に書けない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_daily_at: Option<String>,
    /// この HR_HR 側の記録 (`record:...`、取引に 1 つの種類) が入った取引には出さない。
    /// 記録を読めないときは今までどおり出す (例: 申込書を送った日の記録が入ったら J10 を消して J10c に移す)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_when_recorded: Option<String>,
    /// 同じ取引にこの決まり (ID) の「やること」が出ていれば、この決まりの行は出さない。
    /// 例: 商談の日に商談メモが付いたら (J08b)、同じ取引の前日の確認 (J07) は消す。
    /// 挙げた決まりの行だけが「前から残っているもの」のときは譲らない (どちらも前からのものなら譲る)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub yield_to: Vec<String>,
    /// 同じ取引・同じ担当に別の決まりの行が出ていれば、この決まりの行は出さず、相手の題に一言添える。
    /// 例: 商談の前日の確認 (J07) が出る日は、BPO のアポの受け取り (J06b) を別の行にしない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold_into: Option<FoldSpec>,
    /// 決まったステージを通らずに先のステージへ置かれた契約も見る (D239)。`mtg_held` と一緒に書く。
    /// その契約は、契約の始まりより後の MTG の記録が無いときだけ出す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<SkippedSpec>,
    /// 別の担当に出したこの行を、取引の担当に出ている別の決まりの行に、件数と名前で添える (D222)。
    /// 例: 業務管理部に出した「申込書の返事を確かめる」を、商談の担当の「止まっている商談」に添える
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention_in: Option<FoldSpec>,
    /// ユニットの人の期限切れの件数を、行に書く (暦のユニット長の決まりだけ。期限切れの人がいなければ出さない。D224)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overdue_people: bool,
    /// ユニット長が 1 人も確かまっていない間は、全員を 1 つの仮のチーム ([`PROVISIONAL_UNIT`]) として 1 行だけ出す
    /// (暦のユニット長の決まりだけ。見られるのは管理者だけ。仮の決め)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_team_until_leads: bool,
    /// 見る範囲 (`lookback_days`・`rows_since`) より前の分を、同じ担当に「前から残っている分」の 1 行で出す (D236)。
    /// 担当の項目がある決まりは担当ごと、役割だけの決まりは全部で 1 行。[`ResolvedRule::old_part`] が決まりを作る
    /// 「済み」でしか消えない、HR_HR の中の計算から作る行 (J20d〜J20f) は、数えずに 1 件ずつのまま、
    /// 名前に [`OLD_LABEL`] を付ける (期限は残す)。画面が 1 行にたたみ、開くと 1 件ずつ「済み」を押せる (D252)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub old_rows: bool,
    /// この日付の当日は、行の名前とやることを変えて残す (D242)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_day: Option<OnDaySpec>,
    /// 1 件ずつの行を、何人でも選べる役割の人に分けて出す (D245)。`assignee` の人には件数の 1 行だけを出す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spread: Option<SpreadSpec>,
    /// 1 人に 1 日に出す件数の上限 (`source: "recall_due"` だけ。D247)。残りは件数だけを行に書く
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_limit: Option<u32>,
    /// 全部で 1 行の集計を、毎月この日 (休みならその後の営業日) から月末まで出す (D248)。
    /// 「済み」は月ごとに覚え、次の月にまた出す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month_from_day: Option<u32>,
    /// 件数だけを出す行で、最後の動きが古い取引・応募を数えない線 (D273)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<StaleSpec>,
    /// 「前から残っているもの」の行を、同じ取引に出ている別の決まりの行にまとめる (D249)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold_carried_into: Option<FoldCarriedSpec>,
    /// 担当ごとの件数を、同じ担当の別の決まりの件数の行に足す (D265)。相手の行が無ければ、この決まりの行のまま出す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_count_to: Option<FoldSpec>,
    /// 判定には使わず、行に出すためだけに読む HubSpot の項目。HubSpot に無くても決まりは止めない
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub show_properties: Vec<String>,
    /// 取引に結び付いた求人の公開の状態で、行の形を変える (D133。取引の決まりだけ)。
    /// 求人を読めないときは今の形のまま出す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_listing: Option<LiveListingSpec>,
    /// 短い契約の取引での行の形 (D139)。始まりと終わりの日付が分からない取引は今の形のまま出す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_contract: Option<ShortContractSpec>,
    /// MTG の記録 (録画・開催) で、MTG が済んだかを見る (D154)。記録があってステージが前のままなら、行の文を変える。
    /// 記録を読めないときは今の形のまま出す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtg_held: Option<MtgHeldSpec>,
    /// 案件管理・CRM のページ (`/app/` で始める。`{id}` を取引・応募の ID に置き換える)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_url: Option<String>,
    /// この日付の項目 (商談日など) が動かし始める日 (`go_live_date`) 以降なら、始まりと期限がその日より前でも
    /// 前から残っているものに畳まずに出し、期限は動かし始める日に直して見せる (D116)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_if_on_or_after_go_live: Option<String>,
    /// 「済み」をこの日付の項目 (商談日など) ごとに覚える。日を決め直したら、済みにした後でももう一度出す (D171)。
    /// もう一度出した行の期限は、新しい日の前の営業日 (仮) と元の期限の遅い方
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_per_date: Option<String>,
    /// `keep_if_on_or_after_go_live` で出すときの期限を、動かし始める日と「その日付の n 営業日前」の遅い方にする (D117)。
    /// 無ければ動かし始める日
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_due_business_days_before: Option<u32>,
    /// 古い分 (`lookback_days` より前) を件数だけにする決まりの、件数の文の頭 (例「一次対応のまま」)。
    /// 書くと、範囲の中の分は動かし始める日 (`go_live_date`) より前に始まっていても
    /// 「前から残っているもの」に畳まずに出し、期限は動かし始める日に直して見せる (D131)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_as_count: Option<String>,
    /// 契約のキャンセルの相談が入っている間は出さない (D286。見送り・取り消し・契約し直しで戻る)。
    /// 相談の記録を読めないときは今までどおり出す
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold_on_cancel: bool,
    /// この決まりが、ほかの決まり (番号) の見る範囲より前の分を数える (D198。J11b → J11、J24d → J24c)。
    /// 書くと、その決まりの「範囲より前から止まっている」の注意は出さない (同じ取引を 2 か所で知らせない)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_of: Option<String>,
    /// 1 件ずつ出すのは、始まりがこの日以降のものだけ (それより前は件数だけ。`old_as_count` と一緒に書く。D166)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows_since: Option<NaiveDate>,
}

impl Rule {
    /// `read_daily_at` の時刻 (書いていない・形が違えば None)
    pub fn daily_read_time(&self) -> Option<chrono::NaiveTime> {
        self.read_daily_at
            .as_deref()
            .and_then(|t| chrono::NaiveTime::parse_from_str(t.trim(), "%H:%M").ok())
    }

    /// 担当がユニット長の決まりか (ユニットごとに 1 つ出す)
    pub fn for_unit_leads(&self) -> bool {
        self.assignee
            .iter()
            .any(|a| matches!(a, Assignee::Role(r) if r == UNIT_LEAD))
    }

    /// 始まり (`in_stage`) か元の日 (`date_offset`) をどこから読むか。暦の決まりは None
    pub fn date_source(&self) -> Option<DateSource> {
        match self.kind {
            RuleKind::InStage => Some(match &self.start_property {
                Some(p) => DateSource::Property {
                    property: p.clone(),
                },
                None => DateSource::CurrentStageEntered,
            }),
            RuleKind::DateOffset => self.date.clone(),
            RuleKind::Calendar => None,
        }
    }

    /// 同じ会社の取引に架電禁止が無いかを確かめてから出す決まりか
    pub fn checks_no_call(&self) -> bool {
        (self.conditions.iter()).any(|c| {
            matches!(
                c,
                Condition::WinbackClear { .. } | Condition::NoCallClear { .. }
            )
        })
    }

    /// HR_HR の記録 (`record:...`) を、条件か日付の元に使うか
    fn uses_record_properties(&self) -> bool {
        let r = super::records::is_record_property;
        self.hide_when_recorded.is_some()
            || self
                .conditions
                .iter()
                .flat_map(Condition::properties)
                .any(r)
            || matches!(self.date_source(), Some(DateSource::Property { property }) if r(&property))
    }

    /// 集計の担当ごとに分ける項目
    pub fn aggregate_owner_property(&self) -> Option<&str> {
        self.assignee.iter().find_map(|a| match a {
            Assignee::OwnerProperty(p) => Some(p.as_str()),
            Assignee::Role(_) | Assignee::Instead(_) | Assignee::RoleWhile(_) => None,
        })
    }

    /// 始まりが「担当が付いた日」の決まり (J04 の形)。担当が空の取引は担当が付いたことが無いことがあるので、
    /// 始まりを作成日に差し替えて数える。ほかの決まり (J04c の再架電日など) は差し替えない
    pub fn starts_at_owner_assigned(&self) -> bool {
        self.start_property.as_deref() == Some("hubspot_owner_assigneddate")
    }
}

/// 日付の当日の行の形 ([`Rule::on_day`])。当日は、その日付を確かめた記録 (`not_same_day`) があっても出す
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnDaySpec {
    pub property: String,
    pub label: String,
    pub action: String,
}

/// 同じ担当の別の行にまとめる相手 ([`Rule::fold_into`])
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoldSpec {
    /// まとめる先の決まりの ID
    pub rule: String,
    /// `rule` の行が無いときに、上から順に試す決まりの ID
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub or: Vec<String>,
    /// まとめる先の行の題に添える文
    pub note: String,
}

impl FoldSpec {
    /// まとめる先を、試す順に
    pub fn targets(&self) -> impl Iterator<Item = &str> {
        std::iter::once(&self.rule)
            .chain(&self.or)
            .map(String::as_str)
    }
}

/// 1 件ずつの行を分ける相手 ([`Rule::spread`])
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpreadSpec {
    /// 分ける相手の役割 (何人でも選べる役割)
    pub role: String,
    /// 件数の 1 行のやること
    pub action: String,
}

/// 「前から残っているもの」をまとめる相手 ([`Rule::fold_carried_into`])
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoldCarriedSpec {
    /// まとめる先の決まりの ID (先に書いた決まりの行があれば、それにまとめる)
    pub rules: Vec<String>,
    /// まとめる先の行の題に添える文
    pub note: String,
    /// この決まり (計算から受け取る決まり) に記録がある取引は、その行が出るまで、この行も出さない
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wait_for: String,
}

/// 「済み」の後でもう一度出す日の決め方 ([`Rule::redo_after_done`])
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedoSpec {
    /// 済みにした日から数える営業日 (仮)
    pub business_days: u32,
    /// この日付の n 営業日後より前には出さない (遅い方の日に出す)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<NotBefore>,
    /// 1 つの取引から何行も出る決まりで、番号の末尾がこの文字の行だけを出し直す
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_end: String,
}

/// 日付の項目の n 営業日後
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotBefore {
    pub property: String,
    pub business_days: u32,
}

/// 公開中の求人がある取引での行の形 ([`Rule::live_listing`])
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveListingSpec {
    /// 公開中の求人があれば、やることをこの文にする
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// 公開中の求人があれば、掲載前に確かめる求人 ([`super::drafts::prepublish::is_target`]) がある取引だけ出す
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_pending: bool,
    /// 公開中の求人があれば出さない (D241)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide: bool,
    /// `hide` の例外: 掲載前の確認がそろった取引には、この形で出す (ほかの媒体に載せる続きの仕事。D318)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_check: Option<AfterCheckSpec>,
}

/// 掲載前の確認の後の行の形 ([`LiveListingSpec::after_check`])
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AfterCheckSpec {
    pub action: String,
    /// 期限は、確認した日の n 営業日後 (元の期限の方が遅ければ、そのまま)
    pub business_days: u32,
}

/// 決まったステージを通らずに、先のステージへ直に置かれた契約の見方 ([`Rule::skipped`]。D239)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkippedSpec {
    /// 直に置かれる先のステージの ID (`stages` にも書く)
    pub stage_ids: Vec<String>,
    /// 「そのステージに入った日時」の項目。どれかに値があれば、通ったものとして出さない
    pub passed: Vec<String>,
}

/// 短い契約の取引での行の形 ([`Rule::short_contract`])
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShortContractSpec {
    /// 始まりの日付の項目
    pub property: String,
    /// 終わりの日付の項目
    pub other: String,
    /// この日数以下なら短い契約
    pub days: u32,
    /// 短い契約なら、やることをこの文にする
    pub action: String,
    /// 行の始まりが、契約の始まりからこの日数までの行だけにする (初回の次の定期 MTG だけに添える。D240)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within_days: Option<u32>,
}

/// MTG が済んだかを記録で見る決まり ([`Rule::mtg_held`])
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MtgHeldSpec {
    /// この日以降の MTG の記録があれば済んだとみなす (契約開始日・今のステージに入った日など)。
    /// 無ければ、この行が出た日以降 (D246)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateSource>,
    /// 済んでいたときの行の文
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub action: String,
    /// 「済み」にしても同じ条件のままなら、この営業日でもう一度出す (初回は D191 と同じ。D256)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo_business_days: Option<u32>,
    /// 済んでいたら行を出さない (`action` は書かない)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide: bool,
}

impl ShortContractSpec {
    /// 始まりと終わりの間が `days` 日以下か (どちらかが空・読めない・終わりが始まりより前なら `None`)
    pub fn is_short(&self, start: Option<NaiveDate>, end: Option<NaiveDate>) -> Option<bool> {
        let (start, end) = (start?, end?);
        // 終わりが始まりより前 (入力の誤り) は、長さが分からないとする
        (end >= start).then(|| (end - start).num_days() <= i64::from(self.days))
    }
}

impl FlowConfig {
    /// 動かし始める日 (`go_live_date`) の無い古い表か (D140)。保存した表がこれなら使わず、既定の表で動かす。
    /// 最初の版の表が残っていると、前から残っている分まで期限切れに数えてしまうため
    pub fn is_outdated(&self) -> bool {
        self.go_live_date.is_none()
    }

    /// 既定の表にあって、この表に無い決まり (ID で比べる)。保存した表が既定より少ないかを管理者に知らせる (D140)
    pub fn missing_from_default(&self) -> Vec<Rule> {
        Self::default_rules()
            .rules
            .into_iter()
            .filter(|d| !self.rules.iter().any(|r| r.id == d.id))
            .collect()
    }

    /// 保存された表に、後から既定に足した短い契約の扱い (D139) が無い決まりの見出し。
    /// 既定の決まりの `short_contract` と、短い契約を外す・遅らせる条件の種類のどれかが欠けていれば挙げる。
    /// 日数・項目を直しただけの表は挙げない (種類だけ見る)
    pub fn rules_without_short_contract(&self) -> Vec<&str> {
        let default = Self::default_rules();
        let span = |c: &&Condition| {
            matches!(
                c,
                Condition::SpanLongerThan { .. } | Condition::DaysPassedSince { .. }
            )
        };
        let has_kind = |r: &Rule, c: &Condition| {
            r.conditions
                .iter()
                .any(|x| std::mem::discriminant(x) == std::mem::discriminant(c))
        };
        self.rules
            .iter()
            .filter(|r| {
                r.enabled
                    && default.rules.iter().any(|d| {
                        d.id == r.id
                            && ((d.short_contract.is_some() && r.short_contract.is_none())
                                || d.conditions.iter().filter(span).any(|c| !has_kind(r, c)))
                    })
            })
            .map(|r| r.label.as_str())
            .collect()
    }

    /// 保存された表に、後から既定に足した「再契約の先」の決まりで外す条件 (`winback_clear`。D150) が無い決まりの見出し
    pub fn rules_without_winback_clear(&self) -> Vec<&str> {
        let default = Self::default_rules();
        let has =
            |r: &Rule| (r.conditions.iter()).any(|c| matches!(c, Condition::WinbackClear { .. }));
        self.rules
            .iter()
            .filter(|r| {
                r.enabled && !has(r) && default.rules.iter().any(|d| d.id == r.id && has(d))
            })
            .map(|r| r.label.as_str())
            .collect()
    }

    /// 保存された表に、後から既定に足した架電禁止の条件 (`no_call_clear`。D202) が無い決まりの見出し
    pub fn rules_without_no_call_clear(&self) -> Vec<&str> {
        let default = Self::default_rules();
        let has =
            |r: &Rule| (r.conditions.iter()).any(|c| matches!(c, Condition::NoCallClear { .. }));
        self.rules
            .iter()
            .filter(|r| {
                r.enabled && !has(r) && default.rules.iter().any(|d| d.id == r.id && has(d))
            })
            .map(|r| r.label.as_str())
            .collect()
    }

    /// 保存された表に、後から既定に足した `live_listing` が無い決まりの見出し (D133)。
    /// 管理者がわざと外したのかは見分けられないので、値は足さずに知らせるだけにする
    pub fn rules_without_live_listing(&self) -> Vec<&str> {
        let default = Self::default_rules();
        self.rules
            .iter()
            .filter(|r| {
                r.enabled
                    && r.live_listing.is_none()
                    && default
                        .rules
                        .iter()
                        .any(|d| d.id == r.id && d.live_listing.is_some())
            })
            .map(|r| r.label.as_str())
            .collect()
    }

    /// 保存された表に、後から既定で直した「済み」の扱い (押せない・日がたったら出し直す。D190・D191) が無い決まりの見出し
    pub fn rules_without_redo(&self) -> Vec<&str> {
        let default = Self::default_rules();
        let old = |r: &&Rule| {
            r.enabled
                && r.can_mark_done
                && r.redo_after_done.is_none()
                && default
                    .rules
                    .iter()
                    .any(|d| d.id == r.id && (!d.can_mark_done || d.redo_after_done.is_some()))
        };
        let found = self.rules.iter().filter(old);
        found.map(|r| r.label.as_str()).collect()
    }

    /// 保存された表に、後から既定に足した「キャンセルの相談の間は止める」(D286) が無い決まりの見出し
    pub fn rules_without_cancel_hold(&self) -> Vec<&str> {
        let default = Self::default_rules();
        self.rules
            .iter()
            .filter(|r| {
                r.enabled
                    && !r.hold_on_cancel
                    && (default.rules.iter()).any(|d| d.id == r.id && d.hold_on_cancel)
            })
            .map(|r| r.label.as_str())
            .collect()
    }

    /// 保存された表に、後から既定に足した量の決まり (D245〜D249: 分けて出す・1 日の件数・1 行にまとめる・
    /// 月に 1 回・MTG の結果・満了の材料集めのまとめ) が無い決まりの見出し
    pub fn rules_without_volume(&self) -> Vec<&str> {
        let default = Self::default_rules();
        let has = |r: &Rule| {
            [
                r.spread.is_some(),
                r.daily_limit.is_some(),
                r.month_from_day.is_some(),
                r.fold_carried_into.is_some(),
                r.mtg_held.is_some(),
                r.holding.as_ref().is_some_and(|h| h.one_row),
                r.stale.is_some(),
            ]
        };
        let old = |r: &&Rule| {
            r.enabled
                && (default.rules.iter().filter(|d| d.id == r.id))
                    .any(|d| has(d).iter().zip(has(r)).any(|(d, r)| *d && !r))
        };
        let found = self.rules.iter().filter(old);
        found.map(|r| r.label.as_str()).collect()
    }

    /// 既定の決まりの表
    pub fn default_rules() -> FlowConfig {
        serde_json::from_str(DEFAULT_RULES_JSON).expect("default_rules.json の形が正しい")
    }

    /// JSON を読んで形を検査する。管理者の保存 (`PUT /api/flow/rules`) と起動時の読み込みで使う
    pub fn parse(json: &str) -> Result<FlowConfig, Vec<String>> {
        let cfg: FlowConfig = serde_json::from_str(json)
            .map_err(|e| vec![format!("決まりの表の形が違います: {e}")])?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// 保存された表に、後から既定に足した `keep_due_business_days_before` が無い決まりの見出し。
    /// 管理者がわざと外したのかは見分けられないので、値は足さずに知らせるだけにする
    pub fn rules_without_kept_due(&self) -> Vec<&str> {
        // 動かし始める日が無ければ、この欄は使わない
        if self.go_live_date.is_none() {
            return Vec::new();
        }
        let default = Self::default_rules();
        self.rules
            .iter()
            .filter(|r| {
                r.enabled
                    && r.keep_if_on_or_after_go_live.is_some()
                    && r.keep_due_business_days_before.is_none()
                    && default
                        .rules
                        .iter()
                        .any(|d| d.id == r.id && d.keep_due_business_days_before.is_some())
            })
            .map(|r| r.label.as_str())
            .collect()
    }

    /// 休みの日を読む。`validate` を通った表では失敗しない
    pub fn holiday_set(&self) -> (BTreeSet<NaiveDate>, BTreeSet<(u32, u32)>) {
        let mut days = BTreeSet::new();
        let mut yearly = BTreeSet::new();
        for h in &self.holidays {
            match parse_holiday(h) {
                Some(Holiday::Day(d)) => {
                    days.insert(d);
                }
                Some(Holiday::Yearly(m, d)) => {
                    yearly.insert((m, d));
                }
                None => {}
            }
        }
        (days, yearly)
    }

    /// 形の検査。問題を全部並べて返す (人に見せる文)
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut e = Vec::new();
        if !(5..=1440).contains(&self.cadence_minutes) {
            e.push("周回の間隔 (cadence_minutes) は 5〜1440 分にしてください".into());
        }
        if !(1..=3650).contains(&self.lookback_days) {
            e.push("見る範囲 (lookback_days) は 1〜3650 日にしてください".into());
        }
        if !self.fallback_email.is_empty() && !looks_like_email(&self.fallback_email) {
            e.push("fallback_email がメールアドレスの形ではありません".into());
        }
        for h in &self.holidays {
            if parse_holiday(h).is_none() {
                e.push(format!(
                    "休みの日「{h}」は YYYY-MM-DD か MM-DD で書いてください"
                ));
            }
        }
        if self.no_call_stages.is_empty() {
            e.push("架電禁止のステージ (no_call_stages) を空にはできません".into());
        }
        for n in &self.no_call_stages {
            if n.stage.trim().is_empty()
                || n.stage_id.is_empty()
                || !n.stage_id.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                e.push(format!(
                    "架電禁止のステージ「{}」には、名前と ID (stage_id) の両方を書いてください",
                    n.stage
                ));
            }
        }
        for (role, email) in self.roles.iter().chain(&self.role_candidates) {
            // 決まりの表に書くと、この役割を知らない前の版が表の全部を読めなくなる
            if split_role_key(role).0 == HOLDER {
                e.push(format!(
                    "「{HOLDER}」は決まりの表に書けません。役割の画面で選んでください"
                ));
            // 表に役割の名前だけを並べておく書き方 (人は空) も許す
            } else if !known_role_key(role) && !(role == FIRST_CONTACT && email.is_empty()) {
                e.push(format!("役割「{role}」は決まった名前ではありません（ユニット長は「ユニット長:ユニットの名前」、一次対応の担当は「一次対応の担当:メール」）"));
            }
            if !email.is_empty() && !looks_like_email(email) {
                e.push(format!(
                    "役割「{role}」のメールがアドレスの形ではありません"
                ));
            }
        }
        let mut ids = BTreeSet::new();
        for r in &self.rules {
            if !ids.insert(r.id.as_str()) {
                e.push(format!("決まりID「{}」が 2 回あります", r.id));
            }
            r.validate_into(&mut e);
        }
        if self.rules.is_empty() {
            e.push("決まりが 1 つもありません".into());
        }
        for r in &self.rules {
            if let Some(other) = &r.unless_rule {
                let ok = (self.rules.iter())
                    .any(|x| x.id == *other && x.id != r.id && x.source.is_some());
                if !ok || r.source.is_some() || r.aggregate.is_some() {
                    e.push(format!(
                        "{}: unless_rule「{other}」は、計算から受け取る (source のある) ほかの決まりにしてください",
                        r.id
                    ));
                }
            }
            if let Some(other) = &r.after_done {
                let ok = (self.rules.iter()).any(|x| {
                    x.id == *other && x.id != r.id && x.can_mark_done && x.source.is_some()
                });
                let plain = r.kind == RuleKind::InStage
                    && r.object == ObjectKind::Deal
                    && r.source.is_none()
                    && r.aggregate.is_none();
                if !ok || !plain || r.stages.is_empty() {
                    e.push(format!(
                        "{}: after_done「{other}」は、計算から受け取る (source のある)「済み」を押せるほかの決まりにし、取引の in_stage で stages も書いてください",
                        r.id
                    ));
                }
            }
            if let Some(h) = &r.holding {
                let ok = self
                    .rules
                    .iter()
                    .any(|x| x.id == h.from && x.aggregate == Some(Aggregate::Owner));
                if !ok {
                    e.push(format!(
                        "{}: holding.from「{}」は担当ごとの件数 (aggregate: owner) の決まりにしてください",
                        r.id, h.from
                    ));
                }
            }
            if let Some(x) = &r.fold_into {
                let ok = (x.targets()).all(|to| {
                    (self.rules.iter()).any(|o| o.id == to && o.id != r.id && o.aggregate.is_none())
                });
                if !ok || r.aggregate.is_some() || x.note.trim().is_empty() {
                    e.push(format!(
                        "{}: fold_into「{}」は、件数でまとめないほかの決まりの ID にし、添える文も書いてください",
                        r.id,
                        x.targets().collect::<Vec<_>>().join("・")
                    ));
                }
            }
            if let Some(x) = &r.mention_in {
                let ok = (self.rules.iter()).any(|o| {
                    o.id == x.rule && o.id != r.id && o.aggregate == Some(Aggregate::OwnerRows)
                });
                if !ok || r.aggregate.is_some() || x.note.trim().is_empty() {
                    e.push(format!(
                        "{}: mention_in「{}」は、担当ごとに 1 行 (owner_rows) のほかの決まりの ID にし、添える文も書いてください",
                        r.id, x.rule
                    ));
                }
            }
            if let Some(x) = &r.add_count_to {
                let per_owner = |a: Option<Aggregate>| {
                    matches!(a, Some(Aggregate::Owner | Aggregate::OwnerRows))
                };
                let ok = (self.rules.iter())
                    .any(|o| o.id == x.rule && o.id != r.id && per_owner(o.aggregate));
                if !ok || !per_owner(r.aggregate) || !x.or.is_empty() || x.note.trim().is_empty() {
                    e.push(format!(
                        "{}: add_count_to「{}」は、担当ごとの件数どうしで、ほかの決まりの ID を 1 つと、添える文を書いてください",
                        r.id, x.rule
                    ));
                }
            }
            if let Some(x) = &r.fold_carried_into {
                let known = |id: &String| *id != r.id && ids.contains(id.as_str());
                let ok = !x.rules.is_empty()
                    && x.rules.iter().all(known)
                    && (x.wait_for.is_empty() || known(&x.wait_for));
                if !ok || r.aggregate.is_some() || x.note.trim().is_empty() {
                    e.push(format!(
                        "{}: fold_carried_into の rules・wait_for は、表にあるほかの決まりの ID にし、添える文も書いてください",
                        r.id
                    ));
                }
            }
            if (r.source).is_some_and(|s| s.is_recall() && s != RecordSource::RecallDue)
                && !(self.rules.iter()).any(|x| x.source == Some(RecordSource::RecallDue))
            {
                e.push(format!(
                    "{}: recall_called・recall_old は、recall_due の決まりと一緒に書いてください",
                    r.id
                ));
            }
            for y in &r.yield_to {
                if *y == r.id || !ids.contains(y.as_str()) {
                    e.push(format!(
                        "{}: yield_to「{y}」は、表にあるほかの決まりの ID にしてください",
                        r.id
                    ));
                }
            }
        }
        if e.is_empty() {
            Ok(())
        } else {
            Err(e)
        }
    }
}

impl Rule {
    fn validate_into(&self, e: &mut Vec<String>) {
        let id = &self.id;
        let p = |m: String| format!("{id}: {m}");
        if id.is_empty()
            || id.len() > 16
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            e.push(format!(
                "決まりID「{id}」は英数字・_・- の 16 文字までにしてください"
            ));
        }
        for (name, v) in [
            ("label", &self.label),
            ("step_from", &self.step_from),
            ("action", &self.action),
        ] {
            if v.trim().is_empty() || v.chars().count() > 200 {
                e.push(p(format!("{name} は 1〜200 文字にしてください")));
            }
        }
        for s in self.stages.iter().chain(&self.not_stages) {
            if s.pipeline.trim().is_empty() || (s.stage.is_empty() && s.stage_id.is_empty()) {
                e.push(p(
                    "ステージはパイプラインと、表示名か ID を書いてください".into()
                ));
            }
        }
        let mut props: Vec<&str> = Vec::new();
        for c in &self.conditions {
            props.extend(c.properties());
            let nested: &[Condition] = match c {
                Condition::AnyOf { conditions } | Condition::NoneOf { conditions } => {
                    if conditions.is_empty() || conditions.iter().any(|x| !x.is_scope()) {
                        e.push(p(
                            "any_of・none_of の中には、空・値・同じ・チームの条件を 1 つ以上書いてください"
                                .into(),
                        ));
                    }
                    conditions
                }
                _ => std::slice::from_ref(c),
            };
            for c in nested {
                match c {
                    Condition::In { values, .. } if values.is_empty() => {
                        e.push(p("in の条件に値がありません".into()))
                    }
                    Condition::ContractNotCancelled {
                        pipeline,
                        stage_ids,
                    } if pipeline.is_empty() || stage_ids.is_empty() => e.push(p(
                        "contract_not_cancelled の条件にパイプラインとステージの ID がありません"
                            .into(),
                    )),
                    Condition::UnrecordedSinceGoLive {
                        property,
                        stage_ids,
                    } if stage_ids.is_empty()
                        || !super::records::is_record_property(property) =>
                    {
                        e.push(p(
                            "unrecorded_since_go_live の条件には record: の記録とステージの ID を書いてください".into(),
                        ))
                    }
                    Condition::Renewal {
                        pipeline,
                        ended_stage_ids,
                        ..
                    } if pipeline.is_empty() || ended_stage_ids.is_empty() => e.push(p(
                        "renewal の条件にパイプラインと、終わった契約のステージの ID がありません"
                            .into(),
                    )),
                    Condition::NoNextContract { pipelines, .. } if pipelines.is_empty() => {
                        e.push(p("no_next_contract の条件にパイプラインがありません".into()))
                    }
                    Condition::OwnerInTeam { teams, .. }
                        if teams.is_empty() || teams.iter().any(|t| t.trim().is_empty()) =>
                    {
                        e.push(p("owner_in_team の条件にチームの名前がありません".into()))
                    }
                    _ => {}
                }
            }
        }
        props.extend(self.start_property.as_deref());
        props.extend(self.start_fallback_property.as_deref());
        if let Some(x) = &self.start_when_set {
            if self.kind != RuleKind::InStage
                || self.object != ObjectKind::Deal
                || self.source.is_some()
                || super::records::is_record_property(x)
            {
                e.push(p(
                    "start_when_set は、HubSpot を検索する取引の in_stage の決まりに、HubSpot の項目で書いてください"
                        .into(),
                ));
            }
            props.push(x);
        }
        props.extend(self.due.property.as_deref());
        props.extend(self.done_per_date.as_deref());
        if let Some(x) = &self.redo_after_done {
            let days = |n: u32| (1..=60).contains(&n);
            if !self.can_mark_done
                || self.kind == RuleKind::Calendar
                || !days(x.business_days)
                || x.not_before
                    .as_ref()
                    .is_some_and(|b| !days(b.business_days))
            {
                e.push(p(
                    "redo_after_done は「済み」を押せる、暦でない決まりに、1〜60 営業日で書いてください"
                        .into(),
                ));
            }
            props.extend(x.not_before.as_ref().map(|b| b.property.as_str()));
        }
        if self.count_old
            && (self.kind == RuleKind::Calendar
                || self.source.is_some()
                || self.aggregate.is_some()
                || self.old_as_count.is_some())
        {
            e.push(p(
                "count_old は、HubSpot を検索して 1 件ずつ出す決まりにだけ書けます".into(),
            ));
        }
        if (self.lead_business_days).is_some_and(|n| {
            n > 60 || self.kind != RuleKind::DateOffset || self.due != Due::default()
        }) {
            e.push(p(
                "lead_business_days は、date_offset で期限 (due) を書かない決まりに、60 営業日までで書いてください"
                    .into(),
            ));
        }
        if self.done_per_date.is_some() && !self.can_mark_done {
            e.push(p(
                "done_per_date は「済み」を押せる決まりにだけ書けます".into()
            ));
        }
        match &self.date {
            Some(DateSource::Property { property }) => props.push(property),
            Some(DateSource::NextAction {
                next,
                idle,
                idle_days,
            }) => {
                props.extend(next.iter().chain(idle).map(String::as_str));
                if next.is_empty() || *idle_days > 365 || self.stages.is_empty() {
                    e.push(p(
                        "next_action には次の予定の項目 (next) とステージを書き、idle_days は 365 日までにしてください"
                            .into(),
                    ));
                }
            }
            Some(DateSource::LastMtg { start }) => {
                props.push(start);
                if self.stages.is_empty() {
                    e.push(p("last_mtg にはステージを書いてください".into()));
                }
            }
            Some(DateSource::LatestOf { properties }) => {
                props.extend(properties.iter().map(String::as_str));
                if properties.is_empty() || (self.stages.is_empty() && self.pipelines.is_empty()) {
                    e.push(p(
                        "latest_of には日付の項目 (properties) と、ステージかパイプラインを書いてください"
                            .into(),
                    ));
                }
            }
            _ => {}
        }
        let mut owner_seen = false;
        for a in &self.assignee {
            match a {
                Assignee::OwnerProperty(x) => {
                    owner_seen = true;
                    props.push(x)
                }
                Assignee::Role(r) => {
                    if !can_receive(r) {
                        e.push(p(format!("役割「{r}」は決まった名前ではありません")));
                    }
                }
                Assignee::RoleWhile(w) => {
                    if !can_receive(&w.role)
                        || w.pipeline.trim().is_empty()
                        || w.note.trim().is_empty()
                        || w.conditions.is_empty()
                        || !w.conditions.iter().all(|c| match c {
                            Condition::AnyOf { conditions } => {
                                conditions.iter().all(Condition::is_scope)
                            }
                            c => c.is_scope(),
                        })
                        || self.aggregate.is_some()
                    {
                        e.push(p(
                            "role_while には、決まった名前の役割・パイプライン・添える文と、空・値・同じ・チームの条件を書いてください（集計の決まりには書けません）"
                                .into(),
                        ));
                    }
                    for c in &w.conditions {
                        props.extend(c.properties());
                    }
                }
                Assignee::Instead(r) => {
                    if !can_receive(r) || r == UNIT_LEAD {
                        e.push(p(format!("役割「{r}」は決まった名前ではありません")));
                    }
                    if !owner_seen {
                        e.push(p(
                            "instead は担当の項目 (owner_property) の後に書いてください".into(),
                        ));
                    }
                }
            }
        }
        if props.iter().any(|x| super::records::is_record_property(x))
            && (self.object != ObjectKind::Deal || self.stages.is_empty())
        {
            e.push(p(
                "record: の記録を使う決まりは、取引で、ステージを書いてください".into(),
            ));
        }
        props.extend((self.skipped.iter()).flat_map(|s| s.passed.iter().map(String::as_str)));
        for x in props {
            if !valid_property(x) {
                e.push(p(format!(
                    "項目名「{x}」は英小文字・数字・_ で書いてください"
                )));
            }
        }
        if let Some(u) = &self.app_url {
            if !u.starts_with("/app/") {
                e.push(p("app_url は /app/ で始めてください".into()));
            }
        }
        if let Some(n) = self.lookback_days {
            if !(1..=3650).contains(&n) {
                e.push(p("lookback_days は 1〜3650 日にしてください".into()));
            }
        }
        if let Some(x) = &self.old_as_count {
            if x.trim().is_empty() || x.chars().count() > 40 {
                e.push(p("old_as_count は 1〜40 字で書いてください".into()));
            }
            if self.kind == RuleKind::Calendar || self.source.is_some() || self.aggregate.is_some()
            {
                e.push(p(
                    "old_as_count は、HubSpot を検索して 1 件ずつ出す決まりにだけ書けます".into(),
                ));
            }
        }
        if self.old_rows
            && (self.aggregate.is_some()
                || (self.source.is_some() && !self.can_mark_done)
                || self.count_old
                || self.kind == RuleKind::Calendar
                || self.uses_record_properties())
        {
            e.push(p(
                "old_rows は、HubSpot を検索して 1 件ずつ出す、HR_HR の記録を使わない決まりか、計算から渡す「済み」を押せる決まりにだけ書けます"
                    .into(),
            ));
        }
        if let Some(s) = &self.stale {
            let counted = self.aggregate == Some(Aggregate::CountTotal)
                || (self.old_rows && self.aggregate_owner_property().is_none());
            if !counted || self.source.is_some() || self.kind != RuleKind::InStage {
                e.push(p("stale は、全部で 1 行の件数だけを出す in_stage の決まり (count_total か、担当で分けない old_rows) にだけ書けます".into()));
            }
            if !(1..=120).contains(&s.months) || !(1..=2).contains(&s.properties.len()) {
                e.push(p(
                    "stale には、月数 (1〜120) と日付の項目 (1〜2 個) が要ります".into(),
                ));
            }
            if (s.properties.iter().chain(&s.keep_if_recent))
                .any(|x| !valid_property(x) || super::records::is_record_property(x))
            {
                e.push(p("stale の項目は HubSpot の項目で書いてください".into()));
            }
        }
        if self.aggregate == Some(Aggregate::CountTotal) && self.month_from_day.is_none() {
            e.push(p("count_total には month_from_day が要ります".into()));
        }
        if self.on_day.as_ref().is_some_and(|d| {
            self.aggregate.is_some()
                || d.property.trim().is_empty()
                || d.label.trim().is_empty()
                || d.action.trim().is_empty()
        }) {
            e.push(p(
                "on_day は 1 件ずつ出す決まりに、日付の項目・名前・やることを書いてください".into(),
            ));
        }
        if self.rows_since.is_some() && self.old_as_count.is_none() {
            e.push(p("rows_since は old_as_count と一緒に書いてください".into()));
        }
        if let Some(n) = self.refresh_minutes {
            if !(5..=1440).contains(&n) {
                e.push(p("refresh_minutes は 5〜1440 分にしてください".into()));
            }
        }
        if let Some(x) = &self.hide_when_recorded {
            let ok = x
                .strip_prefix(super::records::PREFIX)
                .and_then(super::records::kind)
                .is_some_and(|k| !k.per_listing);
            if !ok || self.object != ObjectKind::Deal {
                e.push(p(format!(
                    "hide_when_recorded「{x}」は、取引に 1 つの record: の記録で書いてください"
                )));
            }
        }
        if let Some(l) = &self.live_listing {
            let empty_action = l.action.as_ref().is_some_and(|a| a.trim().is_empty())
                || (l.after_check.as_ref()).is_some_and(|a| !l.hide || a.action.trim().is_empty());
            if self.object != ObjectKind::Deal
                || empty_action
                || (l.action.is_none() && !l.only_pending && !l.hide)
            {
                e.push(p(
                    "live_listing は取引の決まりに、action (空でない文)・only_pending・hide のどれかを書いてください (after_check は hide と一緒に)"
                        .into(),
                ));
            }
        }
        if (self.mtg_held.as_ref()).is_some_and(|m| m.hide != m.action.trim().is_empty()) {
            e.push(p(
                "mtg_held には、action (空でない文) か hide のどちらか一方を書いてください".into(),
            ));
        }
        if (self.mtg_held.as_ref()).is_some_and(|m| {
            m.redo_business_days
                .is_some_and(|d| m.hide || !(1..=60).contains(&d))
        }) {
            e.push(p(
                "mtg_held の redo_business_days は、action と一緒に 1〜60 で書いてください".into(),
            ));
        }
        if let Some(s) = &self.skipped {
            let ok = !s.stage_ids.is_empty()
                && !s.passed.is_empty()
                && self.mtg_held.is_some()
                && self.object == ObjectKind::Deal;
            if !ok {
                e.push(p(
                    "skipped は取引の決まりに、stage_ids と passed を mtg_held と一緒に書いてください"
                        .into(),
                ));
            }
        }
        if let Some(sc) = &self.short_contract {
            if sc.action.trim().is_empty()
                || sc.property.trim().is_empty()
                || sc.other.trim().is_empty()
                || sc.days == 0
                || super::records::is_record_property(&sc.property)
                || super::records::is_record_property(&sc.other)
            {
                e.push(p(
                    "short_contract は、始まりと終わりの日付の項目 (HubSpot の項目)・1 以上の日数・空でない action を書いてください"
                        .into(),
                ));
            }
        }
        if let Some(t) = &self.read_daily_at {
            if self.daily_read_time().is_none() {
                e.push(p(format!("read_daily_at「{t}」は HH:MM で書いてください")));
            }
            if self.refresh_minutes.is_some() {
                e.push(p(
                    "read_daily_at と refresh_minutes は一緒に書けません".into()
                ));
            }
        }
        if let Some(w) = &self.due.month_window {
            if !(1..=28).contains(&w.from_day)
                || !(w.from_day..=31).contains(&w.until_day)
                || self.kind != RuleKind::InStage
                || self.aggregate.is_some()
                || self.due.month_end
                || self.due.property.is_some()
                || self.show_on.is_some()
                || self.show_after_business_days > 0
            {
                e.push(p(
                    "due.month_window は、1 件ずつ出す in_stage に、月の日 (from_day は 1〜28、until_day はそれ以降) だけで書いてください"
                        .into(),
                ));
            }
        }
        if let Some(x) = &self.spread {
            if x.role != FIRST_CONTACT
                || x.action.trim().is_empty()
                || self.kind != RuleKind::InStage
                || self.source.is_some()
                || self.aggregate.is_some()
                || self.can_mark_done
            {
                e.push(p(format!(
                    "spread は、「済み」を押せない 1 件ずつの in_stage に、役割「{FIRST_CONTACT}」と件数の行の文で書いてください"
                )));
            }
        }
        let due_recall = self.source == Some(RecordSource::RecallDue);
        if self.daily_limit.is_some() != due_recall
            || self
                .daily_limit
                .is_some_and(|n| !(1..=SHOWN_LIMIT).contains(&n))
        {
            e.push(p(format!(
                "daily_limit は、recall_due の決まりに 1〜{SHOWN_LIMIT} で書いてください"
            )));
        }
        let monthly = self.month_from_day.is_some();
        if self.month_from_day.is_some_and(|d| !(1..=28).contains(&d))
            || (monthly
                && (self.source.is_some()
                    || match self.aggregate {
                        Some(Aggregate::CountTotal) => false,
                        Some(Aggregate::Total) => !self.due.month_end,
                        _ => true,
                    }))
        {
            e.push(p(
                "month_from_day は、全部で 1 行 (count_total か、期限が月末 (due.month_end) の total) の決まりに、1〜28 の日で書いてください"
                    .into(),
            ));
        }
        if self.one_team_until_leads && (self.kind != RuleKind::Calendar || !self.for_unit_leads())
        {
            e.push(p(
                "one_team_until_leads は、担当がユニット長の calendar の決まりにだけ書けます"
                    .into(),
            ));
        }
        if self.overdue_people && (self.kind != RuleKind::Calendar || !self.for_unit_leads()) {
            e.push(p(
                "overdue_people は、担当がユニット長の calendar の決まりにだけ書けます".into(),
            ));
        }
        if self.show_properties.iter().any(|x| !valid_property(x)) {
            e.push(p(
                "show_properties は HubSpot の項目名で書いてください".into()
            ));
        }
        if self.due.business_days > 60 {
            e.push(p("期限は 60 営業日までにしてください".into()));
        }
        if self
            .show_on
            .as_deref()
            .is_some_and(|w| parse_weekday(w).is_none())
        {
            e.push(p("show_on の曜日は mon〜sun で書いてください".into()));
        }
        if self.show_after_business_days > 60 {
            e.push(p(
                "show_after_business_days は 60 営業日までにしてください".into()
            ));
        }
        match self.kind {
            RuleKind::InStage => {
                if self.stages.is_empty()
                    && self.start_property.is_none()
                    && self.aggregate != Some(Aggregate::Holding)
                {
                    e.push(p("in_stage にはステージか start_property が要ります".into()));
                }
                if self.date.is_some() || self.offset.is_some() || self.calendar.is_some() {
                    e.push(p("in_stage に date・offset・calendar は書けません".into()));
                }
            }
            RuleKind::DateOffset => {
                if self.date.is_none() || self.offset.is_none() {
                    e.push(p("date_offset には date と offset が要ります".into()));
                }
                if matches!(self.date, Some(DateSource::CurrentStageEntered))
                    && self.stages.is_empty()
                    && self.pipelines.is_empty()
                {
                    e.push(p(
                        "current_stage_entered を使うときはステージかパイプラインを書いてください"
                            .into(),
                    ));
                }
                if self.aggregate.is_some_and(|a| {
                    !matches!(
                        a,
                        Aggregate::OwnerRows | Aggregate::Total | Aggregate::UnitLead
                    )
                }) || self.calendar.is_some()
                {
                    e.push(p(
                        "date_offset に書ける集計は owner_rows・total・unit_lead だけです。calendar は書けません"
                            .into(),
                    ));
                }
                if self.offset.is_some_and(|o| o.days.unsigned_abs() > 3650) {
                    e.push(p("offset は ±3650 日までにしてください".into()));
                }
            }
            RuleKind::Calendar => {
                match &self.calendar {
                    None => e.push(p("calendar には回 (calendar) が要ります".into())),
                    Some(CalendarSpec::MonthlyBusinessDay(n)) if !(1..=20).contains(n) => {
                        e.push(p("月の第 n 営業日は 1〜20 にしてください".into()))
                    }
                    Some(CalendarSpec::BeforeMonthEnd(n)) if *n > 15 => e.push(p(
                        "月の最後の営業日の n 営業日前は 0〜15 にしてください".into(),
                    )),
                    Some(CalendarSpec::Weekly(w)) if parse_weekday(w).is_none() => {
                        e.push(p("曜日は mon〜sun で書いてください".into()))
                    }
                    _ => {}
                }
                if !self.stages.is_empty()
                    || !self.conditions.is_empty()
                    || self.aggregate.is_some()
                    || self.date.is_some()
                {
                    e.push(p("calendar にステージ・条件・集計・日付は書けません".into()));
                }
                if self
                    .assignee
                    .iter()
                    .any(|a| matches!(a, Assignee::OwnerProperty(_)))
                {
                    e.push(p("calendar の担当は役割で書いてください".into()));
                }
            }
        }
        if self.hold_on_cancel
            && (self.object != ObjectKind::Deal
                || self.kind == RuleKind::Calendar
                || self.aggregate.is_some())
        {
            e.push(p(
                "hold_on_cancel は、取引を 1 件ずつ出す決まりにだけ書けます".into(),
            ));
        }
        if let Some(source) = self.source {
            let start = source.start_property();
            if self.kind != RuleKind::InStage
                || self.object != ObjectKind::Deal
                || self.start_property.as_deref() != Some(start)
                || self.aggregate
                    != match source {
                        RecordSource::WaitingReceivables | RecordSource::RecallOld => {
                            Some(Aggregate::Total)
                        }
                        RecordSource::RecallDue | RecordSource::RecallCalled => {
                            Some(Aggregate::OwnerRows)
                        }
                        _ => None,
                    }
            {
                e.push(p(format!(
                    "source を使う決まりは、取引の in_stage で、start_property を {start} にし、集計 (aggregate) は計算ごとに決まった形で書いてください"
                )));
            }
        }
        if matches!(
            self.aggregate,
            Some(Aggregate::Owner | Aggregate::OwnerRows)
        ) && self.aggregate_owner_property().is_none()
        {
            e.push(p(
                "担当ごとの集計には owner_property の担当が要ります".into()
            ));
        }
        let by_lead = self.aggregate == Some(Aggregate::UnitLead);
        if by_lead
            && (self.kind != RuleKind::DateOffset
                || self.object != ObjectKind::Deal
                || !self.for_unit_leads())
        {
            e.push(p(
                "unit_lead の集計は、担当がユニット長の、取引の date_offset にだけ書けます".into(),
            ));
        }
        if self.aggregate.is_some() && !by_lead && !monthly && self.can_mark_done {
            e.push(p("集計の決まりは「済み」を押せません".into()));
        }
        match (self.aggregate == Some(Aggregate::Holding), &self.holding) {
            (true, None) => e.push(p("aggregate: holding には holding が要ります".into())),
            (false, Some(_)) => {
                e.push(p("holding は aggregate: holding のときだけ書けます".into()))
            }
            (true, Some(h)) if h.threshold == 0 => {
                e.push(p("holding.threshold は 1 以上にしてください".into()))
            }
            _ => {}
        }
    }
}

enum Holiday {
    Day(NaiveDate),
    Yearly(u32, u32),
}

fn parse_holiday(s: &str) -> Option<Holiday> {
    let s = s.trim();
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Some(Holiday::Day(d));
    }
    let (m, d) = s.split_once('-')?;
    let (m, d): (u32, u32) = (m.parse().ok()?, d.parse().ok()?);
    // 閏年で確かめる (02-29 も書ける)
    NaiveDate::from_ymd_opt(2028, m, d).map(|_| Holiday::Yearly(m, d))
}

pub(crate) fn parse_weekday(s: &str) -> Option<chrono::Weekday> {
    use chrono::Weekday::*;
    Some(match s.trim().to_ascii_lowercase().as_str() {
        "mon" => Mon,
        "tue" => Tue,
        "wed" => Wed,
        "thu" => Thu,
        "fri" => Fri,
        "sat" => Sat,
        "sun" => Sun,
        _ => return None,
    })
}

fn valid_property(s: &str) -> bool {
    // HR_HR 側の記録 (`record:first_mtg_date` など) は、決まった種類だけ
    if let Some(kind) = s.strip_prefix(super::records::PREFIX) {
        return super::records::kind(kind).is_some();
    }
    !s.is_empty()
        && s.len() <= 100
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// 担当の対応表 (3-2) が `flow_settings` の鍵 `roles` に入れる、確かめた役割 (役割名 → メール)。
/// 知らない役割名・アドレスの形でない値があれば全体を読めないものとする
pub fn parse_confirmed_roles(json: &str) -> Result<BTreeMap<String, String>, String> {
    let m: BTreeMap<String, String> = serde_json::from_str(json)
        .map_err(|_| "役割名とメールの組の形ではありません".to_string())?;
    for (role, email) in &m {
        if !known_role_key(role) {
            return Err(format!("役割「{role}」は決まった名前ではありません"));
        }
        if !email.trim().is_empty() && !looks_like_email(email) {
            return Err(format!(
                "役割「{role}」のメールがアドレスの形ではありません"
            ));
        }
    }
    Ok(m)
}

/// 鍵 `holders` に入れる預かり役 (「預かり役:メール」→ メール)。ほかの役割が混じれば全体を読めないものとする
pub fn parse_holders(json: &str) -> Result<BTreeMap<String, String>, String> {
    let m = parse_confirmed_roles(json)?;
    match m.keys().find(|k| split_role_key(k).0 != HOLDER) {
        Some(_) => Err(format!("{HOLDER}でない役割が入っています")),
        None => Ok(m),
    }
}

/// 確かめた役割を、鍵 `roles` に書く分と、鍵 `holders` に書く預かり役に分ける
pub fn split_holders(
    all: &BTreeMap<String, String>,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    (all.clone().into_iter()).partition(|(k, _)| split_role_key(k).0 != HOLDER)
}

fn looks_like_email(s: &str) -> bool {
    match s.trim().split_once('@') {
        Some((a, b)) => !a.is_empty() && b.contains('.') && !b.contains('@') && !s.contains(' '),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// ステージ名を ID に直す
// ---------------------------------------------------------------------------

/// HubSpot のパイプライン 1 本 (ID・表示名・ステージ (ID, 表示名))。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineDef {
    pub id: String,
    pub label: String,
    pub stages: Vec<(String, String)>,
}

/// 取引と応募のパイプライン定義。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pipelines {
    pub deals: Vec<PipelineDef>,
    pub applicants: Vec<PipelineDef>,
}

impl Pipelines {
    fn of(&self, o: ObjectKind) -> &[PipelineDef] {
        match o {
            ObjectKind::Deal => &self.deals,
            ObjectKind::Applicant => &self.applicants,
        }
    }
}

/// ステージを ID に直した決まり。
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedRule {
    pub rule: Rule,
    /// (パイプライン ID, ステージ ID)
    pub stages: BTreeSet<(String, String)>,
    pub not_stages: BTreeSet<(String, String)>,
    /// 今のステージに入った時刻を読むステージ (`current_stage_entered` で使う)。
    /// `stages` を書いていなければ、`pipelines` の全ステージ (`not_stages` を除く)
    pub entered_stages: BTreeSet<(String, String)>,
    /// 元の決まりの見る範囲より前だけを数える決まりなら、その範囲 (`lookback_days`, `rows_since`) ([`Self::old_part`])
    pub old_of: Option<(Option<u32>, Option<NaiveDate>)>,
}

/// 仕事が残っている間は消さない決まりの、見る範囲の日数 (D236)
pub const WHOLE_DAYS: u32 = 3650;
/// 「前から残っている分」の行の名前の後ろに付ける文字 (D236)
pub const OLD_LABEL: &str = "（前から残っている分）";

impl ResolvedRule {
    /// 見る範囲より前の分を、担当ごと (役割だけの決まりは全部で) 1 行の件数にする決まり ([`Rule::old_rows`])
    fn old_part(&self) -> ResolvedRule {
        let r = &self.rule;
        let owner = r.aggregate_owner_property().is_some();
        let rule = Rule {
            id: format!("{}old", r.id),
            label: format!("{}{OLD_LABEL}", r.label),
            aggregate: Some(if owner {
                Aggregate::OwnerRows
            } else {
                Aggregate::CountTotal
            }),
            // 件数の行の添え書きは 1 件ずつの行のもの
            assignee: (r.assignee.iter())
                .filter(|a| !matches!(a, Assignee::RoleWhile(_)))
                .cloned()
                .collect(),
            lookback_days: Some(WHOLE_DAYS),
            refresh_minutes: owner.then_some(60),
            read_daily_at: (!owner).then(|| "07:00".to_string()),
            older_of: Some(r.id.clone()),
            due: Due::default(),
            can_mark_done: false,
            old_rows: false,
            // 人に分けるのは新しい分だけ。古い分は元の担当に件数の 1 行 (D245・D236)
            spread: None,
            fold_carried_into: None,
            rows_since: None,
            old_as_count: None,
            redo_after_done: None,
            yield_to: vec![],
            fold_into: None,
            on_day: None,
            app_url: None,
            keep_if_on_or_after_go_live: None,
            keep_due_business_days_before: None,
            done_per_date: None,
            ..r.clone()
        };
        ResolvedRule {
            rule,
            old_of: Some((r.lookback_days, r.rows_since)),
            ..self.clone()
        }
    }

    /// [`Self::old_part`] が数えるのは、始まりがこの日より前のものだけ
    pub fn old_before(&self, today: NaiveDate, default_lookback: u32) -> Option<NaiveDate> {
        let (days, since) = self.old_of?;
        let day = today - chrono::Duration::days(i64::from(days.unwrap_or(default_lookback)));
        Some(since.map_or(day, |s| s.max(day)))
    }

    /// 計算から渡す 1 件ずつの行が、「前から残っている分」になる境目 (始まりがこの日より前。[`Rule::old_rows`])
    pub fn old_row_before(&self, today: NaiveDate, default_lookback: u32) -> Option<NaiveDate> {
        let days = i64::from(self.rule.lookback_days.unwrap_or(default_lookback));
        (self.rule.old_rows && self.rule.source.is_some())
            .then(|| today - chrono::Duration::days(days))
    }

    /// 行のつなぎ目の番号 (「前から残っている分」の行は、元の決まりの番号)
    pub fn junction(&self) -> &str {
        match (&self.old_of, &self.rule.older_of) {
            (Some(_), Some(parent)) => parent,
            _ => &self.rule.id,
        }
    }

    /// 1 件ずつ出す一番古い始まりの日 (これより前は件数だけ)
    pub fn cutoff(&self, today: NaiveDate, default_lookback: u32) -> NaiveDate {
        let days = match self.old_row_before(today, default_lookback) {
            Some(_) => WHOLE_DAYS,
            None => self.rule.lookback_days.unwrap_or(default_lookback),
        };
        let day = today - chrono::Duration::days(i64::from(days));
        self.rule.rows_since.map_or(day, |s| s.max(day))
    }

    /// 読む項目 (決まりの表に書いたものと、判定に要る最小限だけ)
    pub fn properties(&self) -> Vec<String> {
        let o = self.rule.object;
        let mut out: BTreeSet<String> = BTreeSet::new();
        out.insert(o.pipeline_property().into());
        out.insert(o.stage_property().into());
        out.extend(o.title_property().map(String::from));
        // 「前から残っているもの」を満了の近い順に並べるため (D249)
        if self.for_consultant() {
            out.insert(CONTRACT_END.into());
        }
        if o == ObjectKind::Deal {
            // 下書きを見せてよい人 (取引の担当) を決めるため
            out.insert("hubspot_owner_id".into());
        }
        if self.rule.date_source() == Some(DateSource::CurrentStageEntered)
            || self
                .rule
                .conditions
                .contains(&Condition::NoNewerCompanyDeal)
        {
            out.insert(CURRENT_STAGE_ENTERED.into());
        }
        out.extend(self.rule.due.property.clone());
        out.extend(self.rule.keep_if_on_or_after_go_live.clone());
        out.extend(self.rule.done_per_date.clone());
        let redo = self.rule.redo_after_done.as_ref();
        out.extend(redo.and_then(|x| Some(x.not_before.as_ref()?.property.clone())));
        for c in &self.rule.conditions {
            out.extend(c.properties().into_iter().map(String::from));
        }
        out.extend(self.rule.start_property.clone());
        out.extend(self.rule.start_fallback_property.clone());
        out.extend(self.rule.start_when_set.clone());
        if let Some(sc) = &self.rule.short_contract {
            out.insert(sc.property.clone());
            out.insert(sc.other.clone());
        }
        if self.rule.live_listing.is_some() {
            // 契約の始まりから後に登録された求人だけを確かめるため (D318)
            out.insert(CONTRACT_START.into());
        }
        out.extend(self.rule.skipped.iter().flat_map(|s| s.passed.clone()));
        match self.rule.mtg_held.as_ref().and_then(|m| m.since.as_ref()) {
            Some(DateSource::Property { property }) => {
                out.insert(property.clone());
            }
            Some(DateSource::CurrentStageEntered) => {
                out.insert(CURRENT_STAGE_ENTERED.into());
            }
            _ => {}
        }
        match &self.rule.date {
            Some(DateSource::Property { property }) => {
                out.insert(property.clone());
            }
            Some(DateSource::NextAction { next, idle, .. }) => {
                out.extend(next.iter().chain(idle).cloned());
                out.insert(CURRENT_STAGE_ENTERED.into());
            }
            Some(DateSource::LatestOf { properties }) => {
                out.extend(properties.iter().cloned());
                out.insert(CURRENT_STAGE_ENTERED.into());
            }
            Some(DateSource::LastMtg { start }) => {
                out.insert(start.clone());
                out.insert(CURRENT_STAGE_ENTERED.into());
            }
            _ => {}
        }
        out.extend(self.rule.on_day.as_ref().map(|d| d.property.clone()));
        out.extend(self.rule.show_properties.iter().cloned());
        for a in &self.rule.assignee {
            match a {
                Assignee::OwnerProperty(p) => {
                    out.insert(p.clone());
                }
                Assignee::RoleWhile(w) => {
                    let props = w.conditions.iter().flat_map(|c| match c {
                        Condition::AnyOf { conditions } | Condition::NoneOf { conditions } => {
                            conditions.iter().flat_map(|x| x.properties()).collect()
                        }
                        c => c.properties(),
                    });
                    out.extend(props.map(str::to_string));
                }
                Assignee::Role(_) | Assignee::Instead(_) => {}
            }
        }
        // 古い分を数えない線は、件数を数える検索でだけ使う (1 件ずつの行は読まない)
        if let (Some(s), Some(Aggregate::CountTotal)) = (&self.rule.stale, self.rule.aggregate) {
            out.extend(s.properties.iter().chain(&s.keep_if_recent).cloned());
        }
        if self.rule.aggregate == Some(Aggregate::ImportName) {
            out.insert("hs_object_source".into());
            out.insert("hs_object_source_detail_1".into());
        }
        // 契約ごとに入れ直す記録を使う決まりは、前の契約の記録を見分けるのに、ステージに入った時刻が要る (D171)
        let hide = self.rule.hide_when_recorded.as_ref();
        if (out.iter().chain(hide)).any(|p| super::records::is_per_contract_property(p)) {
            out.insert(CURRENT_STAGE_ENTERED.into());
        }
        out.retain(|p| !super::records::is_record_property(p));
        out.into_iter().collect()
    }

    /// 前の契約のものかを、成約・納品管理へ入った日時で見分けるものを使うか (「申込書を送った」・J13 の印。D182)
    pub fn follows_contract_close(&self) -> bool {
        let at_close = |p: &str| {
            p.strip_prefix(super::records::PREFIX)
                .is_some_and(super::records::renews_at_close)
        };
        self.rule.after_done.is_some()
            || self
                .rule
                .hide_when_recorded
                .as_deref()
                .is_some_and(at_close)
            || self.uses_property(at_close)
    }

    /// HR_HR 側の記録 (`record:...`) を日付の元・条件・期限のどれかに使うか
    pub fn uses_records(&self) -> bool {
        self.uses_property(super::records::is_record_property)
    }

    /// HR_HR 側の記録を一度も読めていなくても判定できるか: 記録を使うのが、
    /// 確かめた印 (`not_same_day`、無い扱いで出す) か `unrecorded_since_go_live` (その分だけ外す) だけ
    pub fn judges_without_records(&self) -> bool {
        let mut strict = self.clone();
        strict.rule.conditions.retain(|c| {
            !matches!(
                c,
                Condition::NotSameDay { .. } | Condition::UnrecordedSinceGoLive { .. }
            )
        });
        !strict.uses_records()
    }

    /// 記録を読めない間は出さないステージ (`unrecorded_since_go_live` の `stage_ids`)
    pub fn stages_needing_records(&self) -> Vec<&str> {
        self.rule
            .conditions
            .iter()
            .filter_map(|c| match c {
                Condition::UnrecordedSinceGoLive { stage_ids, .. } => Some(stage_ids),
                _ => None,
            })
            .flatten()
            .map(String::as_str)
            .collect()
    }

    /// 掲載前の確認がそろったかで行の形を変えるか (記録を読めなければ、付けずに今の形のまま出す)
    pub fn shows_after_check(&self) -> bool {
        (self.rule.live_listing.as_ref()).is_some_and(|l| l.after_check.is_some())
    }

    /// 求人ごとの記録 (`record:prepublish_ok` など) を使うか
    pub fn uses_listing_records(&self) -> bool {
        self.uses_property(|p| {
            p.strip_prefix(super::records::PREFIX)
                .and_then(super::records::kind)
                .is_some_and(|k| k.per_listing)
        })
    }

    fn uses_property(&self, r: impl Fn(&str) -> bool) -> bool {
        matches!(self.rule.date_source(), Some(DateSource::Property { property }) if r(&property))
            || self.rule.due.property.as_deref().is_some_and(&r)
            || self.rule.start_fallback_property.as_deref().is_some_and(&r)
            || self.rule.conditions.iter().any(|c| {
                c.property().is_some_and(&r)
                    || matches!(c, Condition::SameAs { other, .. } | Condition::NotSameDay { other, .. } | Condition::SpanLongerThan { other, .. } if r(other))
            })
    }

    /// 運用中の契約をコンサル担当に 1 件ずつ出す決まりか (行に契約の満了日を出す。D249)
    pub fn for_consultant(&self) -> bool {
        self.rule.object == ObjectKind::Deal
            && self.rule.source.is_none()
            && self.rule.aggregate.is_none()
            && (self.rule.assignee.iter())
                .any(|a| matches!(a, Assignee::OwnerProperty(p) if p == "consultant"))
    }

    /// 同じ会社の取引を調べる条件を使うか
    pub fn uses_company_deals(&self) -> bool {
        self.rule
            .conditions
            .iter()
            .any(Condition::needs_company_deals)
    }

    /// 始まり・元の日を HubSpot の Search では絞れないか (今いるステージの取引を全部読む)
    pub fn reads_whole_stage(&self) -> bool {
        self.record_dated()
            || matches!(
                self.rule.date,
                Some(DateSource::NextAction { .. } | DateSource::LastMtg { .. })
            )
    }

    /// 始まり・元の日が HR_HR 側の記録か (HubSpot の Search では日付で絞れない)
    pub fn record_dated(&self) -> bool {
        matches!(self.rule.date_source(), Some(DateSource::Property { property })
            if super::records::is_record_property(&property))
    }
}

/// 決まりを止めたときの `problems` の文の決まった部分 (朝の知らせが、数に入っていない決まりを見分けるのに使う)
pub const NAME_MISMATCH: &str = "設定の名前が HubSpot と合わないため止めています";
/// 足した側のステージだけを外したときの文 (決まりは動いている。D203)
pub const STAGE_DROPPED: &str =
    "HubSpot に見つからないステージだけを外し、ほかのステージで動かしています";
pub const NO_PROPERTY: &str = "項目が無いため判定できません";

/// 決まりのステージを ID に直す。見つからない決まりは止め (返す一覧に入れない)、理由を `problems` に足す。
/// 止めてある決まり (`enabled: false`) は黙って外す
pub fn resolve(cfg: &FlowConfig, pipelines: &Pipelines) -> (Vec<ResolvedRule>, Vec<String>) {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for rule in cfg.rules.iter().filter(|r| r.enabled) {
        let defs = pipelines.of(rule.object);
        let mut miss = Vec::new();
        let mut dropped = Vec::new();
        let mut map = |refs: &[StageRef]| -> BTreeSet<(String, String)> {
            let mut set = BTreeSet::new();
            for r in refs {
                let lost = if r.optional { &mut dropped } else { &mut miss };
                let Some(p) = defs.iter().find(|p| p.id == r.pipeline) else {
                    lost.push(format!("パイプライン「{}」", r.pipeline));
                    continue;
                };
                let found = if !r.stage_id.is_empty() {
                    p.stages.iter().find(|(id, _)| *id == r.stage_id)
                } else {
                    p.stages.iter().find(|(_, l)| l.trim() == r.stage.trim())
                };
                match found {
                    Some((id, _)) => {
                        set.insert((p.id.clone(), id.clone()));
                    }
                    None => lost.push(format!(
                        "ステージ「{}」（{}）",
                        if r.stage_id.is_empty() {
                            &r.stage
                        } else {
                            &r.stage_id
                        },
                        p.label
                    )),
                }
            }
            set
        };
        let stages = map(&rule.stages);
        let not_stages = map(&rule.not_stages);
        for pid in &rule.pipelines {
            if !defs.iter().any(|p| &p.id == pid) {
                miss.push(format!("パイプライン「{pid}」"));
            }
        }
        // 1 つも残らなければ、全部のステージの取引を読んでしまうので止める
        if stages.is_empty() && !rule.stages.is_empty() {
            miss.append(&mut dropped);
        }
        if !dropped.is_empty() {
            problems.push(format!(
                "「{}」: {STAGE_DROPPED}: {}",
                rule.label,
                dropped.join("、")
            ));
        }
        if miss.is_empty() {
            let entered_stages = if rule.date_source() != Some(DateSource::CurrentStageEntered) {
                BTreeSet::new()
            } else if !stages.is_empty() {
                stages.clone()
            } else {
                defs.iter()
                    .filter(|p| rule.pipelines.contains(&p.id))
                    .flat_map(|p| {
                        p.stages
                            .iter()
                            .map(move |(id, _)| (p.id.clone(), id.clone()))
                    })
                    .filter(|k| !not_stages.contains(k))
                    .collect()
            };
            let one = ResolvedRule {
                rule: rule.clone(),
                stages,
                not_stages,
                entered_stages,
                old_of: None,
            };
            let old = (rule.old_rows && rule.source.is_none()).then(|| one.old_part());
            out.push(one);
            out.extend(old);
        } else {
            problems.push(format!(
                "「{}」: {NAME_MISMATCH}: {}",
                rule.label,
                miss.join("、")
            ));
        }
    }
    (out, problems)
}

/// HubSpot にある項目の名前 (取引と応募)。起動時と定義の読み直しのときに読む
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObjectProperties {
    pub deals: BTreeSet<String>,
    pub applicants: BTreeSet<String>,
}

impl ObjectProperties {
    pub fn of(&self, o: ObjectKind) -> &BTreeSet<String> {
        match o {
            ObjectKind::Deal => &self.deals,
            ObjectKind::Applicant => &self.applicants,
        }
    }
}

/// 決まりが使う項目が HubSpot にあるかを見る。無い項目があれば、その決まりだけを止めて理由を `problems` に足す
/// (無い項目を検索に入れると検索ごと断られるため)。
/// 応募で「今のステージに入った日」の項目が無いときは、作成日から数える (そう書く)
pub fn check_properties(
    rules: Vec<ResolvedRule>,
    props: &ObjectProperties,
) -> (Vec<ResolvedRule>, Vec<String>) {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for mut rule in rules {
        // 暦・預かり・HR_HR の中の計算から受け取る決まりは、HubSpot の項目を検索に使わない
        if rule.rule.kind == RuleKind::Calendar
            || rule.rule.source.is_some()
            || rule.rule.aggregate == Some(Aggregate::Holding)
        {
            out.push(rule);
            continue;
        }
        let o = rule.rule.object;
        let have = props.of(o);
        if o == ObjectKind::Applicant
            && rule.rule.date_source() == Some(DateSource::CurrentStageEntered)
            && !have.contains(CURRENT_STAGE_ENTERED)
        {
            let created = o.created_property().to_string();
            match rule.rule.kind {
                RuleKind::InStage => rule.rule.start_property = Some(created),
                _ => rule.rule.date = Some(DateSource::Property { property: created }),
            }
            problems.push(format!(
                "「{}」: HubSpot にステージに入った日の項目が無いため、作成日から数えています",
                rule.rule.label
            ));
        }
        let missing: Vec<String> = rule
            .properties()
            .into_iter()
            .filter(|p| !have.contains(p) && !rule.rule.show_properties.contains(p))
            .collect();
        if missing.is_empty() {
            out.push(rule);
        } else {
            tracing::warn!(
                rule = %rule.rule.id,
                missing = %missing.join(","),
                "flow: 決まりが使う項目が HubSpot に無いため止めています"
            );
            problems.push(format!(
                "「{}」: {NO_PROPERTY}（HubSpot に無い項目が {} 個あります）",
                rule.rule.label,
                missing.len()
            ));
        }
    }
    (out, problems)
}
