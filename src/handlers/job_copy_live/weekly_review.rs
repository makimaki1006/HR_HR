//! 週 1 の案件の見直し（項目 109）。CS が週 1 回、自分の担当の案件のうち「今週見る案件」だけを理由つきで並べる。
//!
//! - 入力は案件管理の既存の計算だけ。危ない案件の名札・最後の接触・満了までの日数・MTG の途絶は
//!   `consultant_risk::rows`（コンサルKPI の `deal_rows` を呼ぶ）、応募の減り方は `proactive` の結果。
//!   同じ計算をここに書き写さない。出す数字は案件管理の画面と同じになる。
//! - 継続のヨミは、受け取っている行のステージ名から読む（HubSpot の読み取りは増やさない）。
//! - 日数の理由を出した事実と同じ意味の名札（接触 30 日超・MTG の帯・満了 60 日以内）は出さず、点も足さない。
//! - ここで決めるのは「どの理由を載せるか（点数としきい値）・並び・1 人あたりに最初に出す件数」だけ。
//!   点としきい値は仮で、環境変数 `WEEKLY_REVIEW_SETTINGS` の JSON で変える。読む所は [`settings`] 1 か所
//!   （あとで監査 Turso の設定表へ移すときは、この関数だけを変える）。
//! - 1 人あたりの件数（既定 10 件）は最初に出す件数。理由のある案件の件数も返し、残りは画面から開ける。
//! - 次の手（CS アクションの予定日 `actionyotei`・内容 `actionnaiyou`）の保存は、
//!   `WEEKLY_REVIEW_WRITES_ENABLED` が無いと**何も起きない**（HubSpot にも台帳にも触らない）。
//!   保存するときも、案件管理の既存の書き込みの経路（`PATCH /api/crm/deals/{id}`）をそのまま呼ぶ
//!   （認可・台帳・再送・監査はそちらのまま）。
//! - 人の順位は作らない（ADR-049）。担当は名前の順に並べる。
use super::consultant_risk;
use super::listings::tools::proactive::{self, ProactiveItem, ProactiveResponse, ProactiveStatus};
use super::owner_todo::OwnerQuery;
use super::*;
use crate::handlers::cs_dashboard as cs;
use axum::{
    body::{Body, Bytes},
    extract::Path,
    http::{Method, Request as HttpRequest},
    routing::post,
};
use std::collections::BTreeSet;
use std::sync::OnceLock;
use tower::ServiceExt;

/// 設定の JSON（環境変数）。値はすべて仮。
pub(super) const SETTINGS_ENV: &str = "WEEKLY_REVIEW_SETTINGS";
/// 次の手の保存を開く環境変数。無ければ保存しない。
pub(super) const WRITES_ENV: &str = "WEEKLY_REVIEW_WRITES_ENABLED";
/// 次の手として書ける取引の項目（HubSpot の内部名。`src/crm/stage_rule_property_defs.json` の定義と一致）。
pub(super) const ACTION_FIELDS: [&str; 2] = ["actionyotei", "actionnaiyou"];

/// 理由ごとの点数としきい値、1 人あたりの件数。すべて仮（設定で変える）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    /// MTG がこの日数以上空いていたら理由にする。
    pub(super) mtg_gap_days: i64,
    pub(super) mtg_gap_points: i64,
    /// 最後の接触がこの日数を超えて空いていたら理由にする。
    pub(super) contact_gap_days: i64,
    pub(super) contact_gap_points: i64,
    /// 満了までこの日数以内なら理由にする。
    pub(super) expiry_days: i64,
    /// 満了が近いとみなす日数（この日数以内は一番重い）。
    pub(super) expiry_near_days: i64,
    /// 満了が中くらいとみなす日数（この日数以内は 2 番目）。
    pub(super) expiry_mid_days: i64,
    /// 満了が近く継続のヨミが無いときの点数。
    pub(super) expiry_near_points: i64,
    /// 満了が中くらいで継続のヨミが無いときの点数。
    pub(super) expiry_mid_points: i64,
    /// 満了が先のときの点数。
    pub(super) expiry_far_points: i64,
    /// 満了日を過ぎたままの点数。
    pub(super) expired_points: i64,
    /// T・D ヨミ（継続に否定的）の点数。
    pub(super) negative_renewal_points: i64,
    /// 応募が急に減った案件（`proactive` の既存の判定）の点数。しきい値は既存の計算のものを使う。
    pub(super) applications_drop_points: i64,
    /// 応募が少ない案件（`proactive` の `few`）の点数。
    pub(super) applications_few_points: i64,
    /// 「満足度が4以下」の名札の点数。
    pub(super) nps_low_flag_points: i64,
    /// 「接触の記録が無い」の名札の点数。
    pub(super) no_contact_flag_points: i64,
    /// そのほかの危ない案件の名札 1 本あたりの点数。
    pub(super) flag_points: i64,
    /// 1 人あたりに最初に出す件数（残りは画面から開く）。
    pub(super) max_per_consultant: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mtg_gap_days: 30,
            mtg_gap_points: 3,
            contact_gap_days: 30,
            contact_gap_points: 2,
            expiry_days: 90,
            expiry_near_days: 30,
            expiry_mid_days: 60,
            expiry_near_points: 4,
            expiry_mid_points: 3,
            expiry_far_points: 1,
            expired_points: 4,
            negative_renewal_points: 4,
            applications_drop_points: 3,
            applications_few_points: 2,
            nps_low_flag_points: 4,
            no_contact_flag_points: 4,
            flag_points: 1,
            max_per_consultant: 10,
        }
    }
}

impl Settings {
    /// 変な値（負の数・0 件など）で画面が壊れないように整える。
    fn sanitized(mut self) -> Self {
        self.mtg_gap_days = self.mtg_gap_days.clamp(0, 3_650);
        self.contact_gap_days = self.contact_gap_days.clamp(0, 3_650);
        self.expiry_days = self.expiry_days.clamp(0, 3_650);
        self.expiry_near_days = self.expiry_near_days.clamp(0, self.expiry_days);
        self.expiry_mid_days = self
            .expiry_mid_days
            .clamp(self.expiry_near_days, self.expiry_days);
        for points in [
            &mut self.mtg_gap_points,
            &mut self.contact_gap_points,
            &mut self.expiry_near_points,
            &mut self.expiry_mid_points,
            &mut self.expiry_far_points,
            &mut self.expired_points,
            &mut self.negative_renewal_points,
            &mut self.applications_drop_points,
            &mut self.applications_few_points,
            &mut self.nps_low_flag_points,
            &mut self.no_contact_flag_points,
            &mut self.flag_points,
        ] {
            *points = (*points).clamp(0, 100);
        }
        self.max_per_consultant = self.max_per_consultant.clamp(1, 200);
        self
    }
}

/// 設定の名前（`Settings` の項目）。ここに無い名前は、無視したまま黙らないで画面の注意書きに出す。
pub(super) const KNOWN_SETTINGS: [&str; 18] = [
    "mtg_gap_days",
    "mtg_gap_points",
    "contact_gap_days",
    "contact_gap_points",
    "expiry_days",
    "expiry_near_days",
    "expiry_mid_days",
    "expiry_near_points",
    "expiry_mid_points",
    "expiry_far_points",
    "expired_points",
    "negative_renewal_points",
    "applications_drop_points",
    "applications_few_points",
    "nps_low_flag_points",
    "no_contact_flag_points",
    "flag_points",
    "max_per_consultant",
];

/// 設定を読む。**ここ 1 か所だけ**が環境変数を読む（後で設定を移すときは、この関数だけを変える）。
/// 読めなかったときは既定値を使い、知らない名前があれば、そのことを人向けの文で返す。
pub(super) fn settings() -> (Settings, Vec<String>) {
    settings_from(std::env::var(SETTINGS_ENV).ok().as_deref())
}

/// 設定の JSON を読み分ける（環境変数に触らずに確かめられるように分けてある）。
/// 知らない名前は**無視して読み進めるが、無言では終わらせない**（画面の注意書きに出す）。
pub(super) fn settings_from(raw: Option<&str>) -> (Settings, Vec<String>) {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return (Settings::default(), Vec::new());
    };
    let unreadable = || {
        vec![format!(
            "{SETTINGS_ENV} を読めなかったため、仮の値（1 人 {max} 件まで）で表示しています。",
            max = Settings::default().max_per_consultant
        )]
    };
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return (Settings::default(), unreadable());
    };
    let unknown: Vec<String> = value
        .as_object()
        .map(|object| {
            object
                .keys()
                .filter(|key| !KNOWN_SETTINGS.contains(&key.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut problems = Vec::new();
    if !unknown.is_empty() {
        problems.push(format!(
            "{SETTINGS_ENV} に知らない名前があります（無視しました）: {}",
            unknown.join("・")
        ));
    }
    match serde_json::from_value::<Settings>(value) {
        Ok(settings) => (settings.sanitized(), problems),
        Err(_) => {
            problems.extend(unreadable());
            (Settings::default(), problems)
        }
    }
}

/// 次の手の保存が開いているか。`1` か `true` のときだけ true。
pub(super) fn writes_enabled() -> bool {
    writes_enabled_from(std::env::var(WRITES_ENV).ok().as_deref())
}

/// この人が次の手を保存できるか。栓が開いていて、押せる人の一覧 (`FLOW_WRITE_ALLOWED_EMAILS`) にいるとき。
/// 管理者も一覧に無ければ false で、栓が閉じているときと同じに見せる。
fn may_save(state: &AppState, email: &str) -> bool {
    writes_enabled() && state.config.flow_writers.contains(email)
}

/// 環境変数の値から保存の栓を決める（テストで環境変数を触らずに確かめるため分けてある）。
pub(super) fn writes_enabled_from(raw: Option<&str>) -> bool {
    raw.map(str::trim)
        .is_some_and(|v| matches!(v, "1" | "true" | "TRUE"))
}

/// 1 案件の、既存の計算の値（ここで作らない）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Facts {
    /// 危ない案件の名札（案件管理と同じ文言）。
    pub(super) flags: Vec<String>,
    /// 満了までの日数。
    pub(super) days_left: Option<i64>,
    /// 最後の接触からの日数（記録が無ければ None、読めていなければ None）。
    pub(super) days_since_contact: Option<i64>,
    /// 最後の MTG からの日数（記録が無ければ None）。
    pub(super) mtg_days: Option<i64>,
    /// Zoom の開催記録を読めているか。読めていない間は MTG の理由を出さない（既存の計算と同じ）。
    pub(super) mtg_known: bool,
    /// 応募が急に減った案件の文面（`proactive` が作ったもの）。
    pub(super) applications_drop: Option<String>,
    /// 応募が少ない案件の文面（`proactive` の `few`）。
    pub(super) applications_few: Option<String>,
    /// ステージの表示名（継続のヨミを読む。HubSpot の読み取りは増やさない）。
    pub(super) stage: Option<String>,
    /// 継続の「やること」を出さない取引（マーケ関連・紹介料・オプション系）か。
    /// 「継続のヨミが無い」を付けない（既存の判定に合わせる）。
    pub(super) no_renewal_reason: bool,
}

/// 継続のヨミ（納品管理のステージ名から読む）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Renewal {
    /// 継続のヨミに入っていない。
    #[default]
    None,
    /// T ヨミ（継続に否定的。ステージ名にそう書いてある）。
    Negative,
    /// D ヨミ（継続意思不明だが提案中。見込みが低い）。
    Low,
    /// C・B ヨミ、または ヨミと読めるが段階が分からないもの（継続の話を進めている）。
    Progress,
}

/// 継続の「やること」を出さない取引（マーケ関連・紹介料・オプション系）か。
/// 判定は既存の 1 か所（`cs_dashboard`）に合わせる（ここでもう一度書かない）。
pub(super) fn no_renewal_reason(name: &str, stage_id: Option<&str>) -> bool {
    stage_id
        .is_some_and(|stage| cs::is_referral_deal(name, stage) || cs::is_option_deal(name, stage))
}

/// ステージの表示名から継続のヨミを読む。全角の英字は半角にそろえてから比べる。
pub(super) fn renewal_of(stage: Option<&str>) -> Renewal {
    let Some(stage) = stage.map(str::trim).filter(|s| !s.is_empty()) else {
        return Renewal::None;
    };
    let text: String = stage
        .chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .collect();
    if !text.contains("ヨミ") {
        return Renewal::None;
    }
    if text.contains("Tヨミ") {
        Renewal::Negative
    } else if text.contains("Dヨミ") {
        Renewal::Low
    } else {
        Renewal::Progress
    }
}

/// 名札がどの事実のものか。日数の理由と同じ事実の名札は出さない（点も足さない）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlagFact {
    /// 接触が 30 日を超えて空いている。
    ContactGap,
    /// MTG の空き（帯の名札・満了 90 日前の MTG）。
    Mtg,
    /// 満了まで 60 日以内。
    Expiry,
    /// 満足度が 4 以下。
    NpsLow,
    /// 接触の記録が無い。
    NoContact,
    /// そのほか。
    Other,
}

fn flag_fact(flag: &str) -> FlagFact {
    match flag {
        "接触が30日を超えて空いている" => FlagFact::ContactGap,
        "MTGが60日以上空いている"
        | "MTGが30〜59日空いている"
        | "満了90日前でMTGが30日以上空いている" => FlagFact::Mtg,
        "満了まで60日以内" => FlagFact::Expiry,
        "満足度が4以下" => FlagFact::NpsLow,
        "接触の記録が無い" => FlagFact::NoContact,
        _ => FlagFact::Other,
    }
}

/// 理由 1 つ。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Reason {
    pub(super) key: String,
    pub(super) text: String,
    pub(super) points: i64,
}

/// 既存の値から理由を作る（純粋関数）。
/// 日数の理由を出した事実と同じ意味の名札は出さない（同じ事実を 2 回出し、点も 2 回足さない）。
pub(super) fn reasons(facts: &Facts, settings: &Settings) -> Vec<Reason> {
    let mut out = Vec::new();
    let mut push = |key: &str, text: String, points: i64| {
        out.push(Reason {
            key: key.into(),
            text,
            points,
        })
    };
    if let Some(text) = facts
        .applications_drop
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        push(
            "applications_drop",
            format!("応募が急に減った（{text}）"),
            settings.applications_drop_points,
        );
    }
    if let Some(text) = facts
        .applications_few
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        push(
            "applications_few",
            format!("応募が少ない（{text}）"),
            settings.applications_few_points,
        );
    }
    // Zoom の開催記録を読めていない間は、残った録画とメールだけの日数で MTG の空きを出さない。
    let mtg_reason = facts.mtg_known
        && facts
            .mtg_days
            .is_some_and(|days| days >= settings.mtg_gap_days);
    if let Some(days) = facts.mtg_days.filter(|_| mtg_reason) {
        push(
            "mtg_gap",
            format!("MTG が {days} 日無い"),
            settings.mtg_gap_points,
        );
    }
    let contact_reason = facts
        .days_since_contact
        .is_some_and(|days| days > settings.contact_gap_days);
    if let Some(days) = facts.days_since_contact.filter(|_| contact_reason) {
        push(
            "contact_gap",
            format!("最後の接触から {days} 日"),
            settings.contact_gap_points,
        );
    }
    let renewal = renewal_of(facts.stage.as_deref());
    let mut expiry_reason = false;
    match facts.days_left {
        Some(days) if days < 0 => {
            expiry_reason = true;
            push(
                "expired",
                format!("満了日を {} 日過ぎている", -days),
                settings.expired_points,
            );
        }
        Some(days) if days <= settings.expiry_days => {
            let points = if days <= settings.expiry_near_days {
                settings.expiry_near_points
            } else if days <= settings.expiry_mid_days {
                settings.expiry_mid_points
            } else {
                settings.expiry_far_points
            };
            // 継続のヨミに入っている案件は、満了が中くらいより先なら出さない（継続の話を進めている）。
            // マーケ関連・紹介料・オプション系は継続の「やること」を出さないので、「継続のヨミが無い」を付けない。
            if renewal == Renewal::None && !facts.no_renewal_reason {
                expiry_reason = true;
                push(
                    "expiry",
                    format!("満了まで {days} 日で継続のヨミが無い"),
                    points,
                );
            } else if renewal != Renewal::None && days > settings.expiry_mid_days {
                expiry_reason = true;
                push("expiry", format!("満了まで {days} 日"), points);
            }
        }
        _ => {}
    }
    // 点は T・D とも同じ（`negative_renewal_points`）。言葉はステージ名に合わせる。
    match renewal {
        Renewal::Negative => push(
            "negative_renewal",
            format!(
                "継続に否定的（{}）",
                facts.stage.as_deref().unwrap_or("").trim()
            ),
            settings.negative_renewal_points,
        ),
        Renewal::Low => push(
            "negative_renewal",
            format!(
                "継続の見込みが低い（{}）",
                facts.stage.as_deref().unwrap_or("").trim()
            ),
            settings.negative_renewal_points,
        ),
        Renewal::None | Renewal::Progress => {}
    }
    for flag in &facts.flags {
        let points = match flag_fact(flag) {
            // 日数の理由を出した事実は、名札でも点でも重ねない。
            FlagFact::ContactGap if contact_reason => continue,
            FlagFact::Mtg if mtg_reason => continue,
            FlagFact::Expiry if expiry_reason => continue,
            // C・B ヨミに入っている案件は、満了の名札だけでも残らないよう外す。
            FlagFact::Expiry if renewal == Renewal::Progress => continue,
            FlagFact::NpsLow => settings.nps_low_flag_points,
            FlagFact::NoContact => settings.no_contact_flag_points,
            FlagFact::ContactGap | FlagFact::Mtg | FlagFact::Expiry | FlagFact::Other => {
                settings.flag_points
            }
        };
        push("flag", flag.clone(), points);
    }
    out
}

/// 用件（理由の種類）。朝の知らせが、「やること」に行がある用件かを用件ごとに見分けるのに使う（D177）。
/// 並びは、知らせに書く順。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Topic {
    ApplicationsDrop,
    ApplicationsFew,
    Mtg,
    Contact,
    Expiry,
    Renewal,
    Nps,
    Other,
}

impl Topic {
    pub(super) fn label(self) -> &'static str {
        match self {
            Topic::ApplicationsDrop => "応募の急な減り",
            Topic::ApplicationsFew => "応募が少ない",
            Topic::Mtg => "MTG の空き",
            Topic::Contact => "接触の空き",
            Topic::Expiry => "満了",
            Topic::Renewal => "継続の見込み",
            Topic::Nps => "満足度",
            Topic::Other => "そのほか",
        }
    }
}

/// 理由がどの用件か。名札は文から見分け、知らない名札は「そのほか」にする（知らせから落とさない）。
fn topic_of(reason: &Reason) -> Topic {
    match reason.key.as_str() {
        "applications_drop" => Topic::ApplicationsDrop,
        "applications_few" => Topic::ApplicationsFew,
        "mtg_gap" => Topic::Mtg,
        "contact_gap" => Topic::Contact,
        "expired" | "expiry" => Topic::Expiry,
        "negative_renewal" => Topic::Renewal,
        _ => match flag_fact(&reason.text) {
            FlagFact::ContactGap | FlagFact::NoContact => Topic::Contact,
            FlagFact::Mtg => Topic::Mtg,
            FlagFact::Expiry => Topic::Expiry,
            FlagFact::NpsLow => Topic::Nps,
            FlagFact::Other if reason.text.starts_with("MTG") => Topic::Mtg,
            FlagFact::Other => Topic::Other,
        },
    }
}

/// 並べ替える前の 1 案件。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) deal_id: String,
    pub(super) name: Option<String>,
    pub(super) company: Option<String>,
    pub(super) consultant: Option<String>,
    pub(super) facts: Facts,
    /// 接触の記録の数。接触の記録を読めていないときは None（画面は「未取得」と出す）。
    pub(super) n_contact: Option<i64>,
    pub(super) actionyotei: Option<String>,
    pub(super) actionnaiyou: Option<String>,
}

/// 画面に出す 1 行。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct ReviewRow {
    pub(super) deal_id: String,
    pub(super) name: Option<String>,
    pub(super) company: Option<String>,
    pub(super) consultant: Option<String>,
    pub(super) score: i64,
    pub(super) reasons: Vec<Reason>,
    pub(super) days_left: Option<i64>,
    pub(super) days_since_contact: Option<i64>,
    /// 接触の記録の数。読めていないときは null。
    pub(super) n_contact: Option<i64>,
    pub(super) mtg_days: Option<i64>,
    pub(super) actionyotei: Option<String>,
    pub(super) actionnaiyou: Option<String>,
}

/// 担当ごとの束。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct ReviewGroup {
    pub(super) consultant: String,
    /// 理由のある案件の件数（上限で切る前の数。画面は「N 件のうち M 件」と出す）。
    pub(super) total: usize,
    pub(super) rows: Vec<ReviewRow>,
}

/// 理由の重さ → 満了の近さの順に並べ、担当ごとに束ねる（純粋関数）。
/// 理由が 1 つも無い案件は出さない（全件の表にはしない）。
/// 件数の上限（`max_per_consultant`）は画面で最初に出す件数として使い、残りは同じ並びで返す（開けるように）。
pub(super) fn review(candidates: Vec<Candidate>, settings: &Settings) -> Vec<ReviewGroup> {
    let mut groups: BTreeMap<String, Vec<ReviewRow>> = BTreeMap::new();
    for candidate in candidates {
        let reasons = reasons(&candidate.facts, settings);
        if reasons.is_empty() {
            continue;
        }
        let score = reasons.iter().map(|r| r.points).sum();
        let row = ReviewRow {
            deal_id: candidate.deal_id,
            name: candidate.name,
            company: candidate.company,
            consultant: candidate.consultant.clone(),
            score,
            reasons,
            days_left: candidate.facts.days_left,
            days_since_contact: candidate.facts.days_since_contact,
            n_contact: candidate.n_contact,
            mtg_days: candidate.facts.mtg_days,
            actionyotei: candidate.actionyotei,
            actionnaiyou: candidate.actionnaiyou,
        };
        groups
            .entry(
                candidate
                    .consultant
                    .filter(|c| !c.trim().is_empty())
                    .unwrap_or_else(|| "担当未登録".into()),
            )
            .or_default()
            .push(row);
    }
    groups
        .into_iter()
        .map(|(consultant, mut rows)| {
            rows.sort_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then_with(|| match (a.days_left, b.days_left) {
                        (Some(x), Some(y)) => x.cmp(&y),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    })
                    .then_with(|| a.deal_id.cmp(&b.deal_id))
            });
            ReviewGroup {
                consultant,
                total: rows.len(),
                rows,
            }
        })
        .collect()
}

/// 既存の計算の行（`consultant_risk::rows` の 1 行）から、並べ替える前の 1 案件を作る。
/// 数字は既存の行から写すだけ（ここで数え直さない）。
#[allow(clippy::too_many_arguments)]
pub(super) fn candidate_of(
    row: &Value,
    company: Option<&str>,
    actionyotei: Option<&str>,
    actionnaiyou: Option<&str>,
    applications_drop: Option<&str>,
    applications_few: Option<&str>,
    mtg_known: bool,
    stage_id: Option<&str>,
) -> Candidate {
    let text = |key: &str| {
        row[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let number = |key: &str| row[key].as_i64();
    let name = text("name");
    // 継続の「やること」を出さない取引か（既存の判定 1 か所に合わせる）。`name` を入れる前に確かめる。
    let no_renewal = no_renewal_reason(name.as_deref().unwrap_or(""), stage_id);
    Candidate {
        deal_id: text("deal_id").unwrap_or_default(),
        name,
        company: company
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        consultant: text("consultant"),
        facts: Facts {
            flags: row["flags"]
                .as_array()
                .map(|flags| {
                    flags
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            days_left: number("days_left"),
            days_since_contact: number("days_since_contact"),
            mtg_days: number("mtg_days"),
            mtg_known,
            applications_drop: applications_drop
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            applications_few: applications_few
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            stage: text("stage"),
            no_renewal_reason: no_renewal,
        },
        n_contact: number("n_contact"),
        actionyotei: actionyotei
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        actionnaiyou: actionnaiyou
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    }
}

/// `proactive` の結果から、案件番号 → 応募の減り方の文面。既存の判定をそのまま使う。
pub(super) fn drops_of(response: &ProactiveResponse) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut put = |item: &ProactiveItem| {
        out.entry(item.deal_id.clone())
            .or_insert_with(|| item.counts.clone());
    };
    for owner in &response.open {
        for item in &owner.items {
            put(item);
        }
    }
    for item in &response.acted {
        put(item);
    }
    for item in &response.expiring {
        put(item);
    }
    for item in &response.long {
        put(item);
    }
    for expired in &response.expired {
        if let Some(item) = &expired.item {
            put(item);
        }
    }
    out
}

fn applications_status(response: &ProactiveResponse) -> &'static str {
    match response.status {
        ProactiveStatus::Ready => "ready",
        ProactiveStatus::Preparing => "preparing",
        ProactiveStatus::Failed => "failed",
    }
}

/// `proactive` の `few`（前の 8 週が 4〜7 件で直近 0 件）から、案件番号 → 文面。読み取りは増やさない。
pub(super) fn few_of(response: &ProactiveResponse) -> BTreeMap<String, String> {
    response
        .few
        .iter()
        .map(|few| (few.deal_id.clone(), few.counts.clone()))
        .collect()
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/job-copy/weekly-review", get(read))
        .route(
            "/api/job-copy/weekly-review/{deal_id}/next-action",
            post(save).route_layer(axum::middleware::from_fn(csrf)),
        )
}

/// 書き込みの CSRF（`/api/crm/*` と同じ規則）。
async fn csrf(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if let Err(message) = crate::check_csrf(&request) {
        return (StatusCode::FORBIDDEN, format!("Forbidden: {message}")).into_response();
    }
    next.run(request).await
}

/// 1 回の見直しの計算の結果。
struct Computed {
    /// シートのデータの日。
    day: Option<chrono::NaiveDate>,
    /// 接触の記録を読めているか（読めていない間は、接触と MTG の理由が付かない）。
    contacts_known: bool,
    zoom_status: &'static str,
    zoom_last_success_at: Option<String>,
    drops: Arc<ProactiveResponse>,
    groups: Vec<ReviewGroup>,
}

/// 理由のある案件を担当ごとに束ねる。画面と、朝の知らせの月曜の件数（[`flagged`]）が同じ計算を使う。
async fn compute(
    service: &JobReadService,
    snapshot: &Arc<owner_todo::Snapshot>,
    field: &str,
    owner: Option<&str>,
    settings: &Settings,
) -> Result<Computed, ReadError> {
    let cq = crate::handlers::call_quality::routes::cq_state()
        .map_err(|_| ReadError(StatusCode::SERVICE_UNAVAILABLE, "consulting_unavailable"))?;
    // コンサルKPI と同じシートを読むので「見ている」に数える（案件管理のアラート案件と同じ）。
    cs::note_view(Some(cs::VIEW_WAIT)).await;
    let sheets = Arc::new(
        cs::load(&cq.client, &cq.store)
            .await
            .map_err(|_| ReadError(StatusCode::SERVICE_UNAVAILABLE, "consulting_unavailable"))?,
    );
    let day = cs::data_as_of(&sheets.meta).and_then(|d| cs::date10(&d));
    let today = day.unwrap_or_else(|| owner_todo::today(chrono::Utc::now()));
    // Zoom の開催記録を読めていない間は、既存の計算が接触と MTG の名札を立てない。この画面も MTG の理由を出さない。
    let mtg_known = sheets.contacts_known();
    let zoom_status = sheets.zoom_status();
    let zoom_last_success_at = sheets.zoom_last_success_at();
    let (snapshot_copy, read_sheets) = (snapshot.clone(), sheets.clone());
    // 危ない案件の名札・最後の接触・満了までの日数・MTG の途絶は、案件管理と同じ計算を呼ぶ。
    let rows = tokio::task::spawn_blocking(move || {
        consultant_risk::rows(&read_sheets, today, &snapshot_copy)
    })
    .await
    .map_err(|_| ReadError(StatusCode::INTERNAL_SERVER_ERROR, "consulting_unavailable"))?;
    // 応募の減り方は、応募が急に減った案件の画面と同じ計算の結果（12 時間ごとの控え）を呼ぶだけ。
    let drops = proactive::current(service).await;
    let drop_texts = drops_of(&drops);
    let few_texts = few_of(&drops);
    let candidates: Vec<Candidate> = rows
        .iter()
        .filter(|row| {
            let id = row["deal_id"].as_str().unwrap_or_default();
            snapshot.matches(id, field, owner)
                // 終わったステージ（解約済み・継続済み）は「やること」と同じように外す
                // （シートの稼働中の印は、解約済みに移した当日まだ残ることがある）。
                && !snapshot.deals.get(id).is_some_and(|d| {
                    owner_todo::ENDED_STAGES.contains(&d.record.value("dealstage").unwrap_or(""))
                })
        })
        .map(|row| {
            let id = row["deal_id"].as_str().unwrap_or_default();
            let deal = snapshot.deals.get(id);
            candidate_of(
                row,
                snapshot.companies.get(id).and_then(|c| c.1.as_deref()),
                deal.and_then(|d| d.assignment.actionyotei.as_deref()),
                deal.and_then(|d| snapshot.action_label(d.assignment.actionnaiyou.as_deref())),
                drop_texts.get(id).map(String::as_str),
                few_texts.get(id).map(String::as_str),
                mtg_known,
                deal.and_then(|d| d.record.value("dealstage")),
            )
        })
        .collect();
    let groups = review(candidates, settings);
    Ok(Computed {
        day,
        contacts_known: mtg_known,
        zoom_status,
        zoom_last_success_at,
        drops,
        groups,
    })
}

/// 理由のある案件（全員分）。朝の知らせが月曜に件数だけを出すのに使う（2-1）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Flagged {
    /// 取引 → 載っている用件（1 つ以上）。
    pub(super) deals: BTreeMap<String, BTreeSet<Topic>>,
    /// まだ読めていなくて、数に入っていない理由（「応募の減り方」など）。
    pub(super) missing: Vec<&'static str>,
}

/// 画面の「全員」と同じ数え方。取引の一覧の準備中・シートを読めないときは `Err`。
pub(super) async fn flagged(service: &JobReadService) -> Result<Flagged, ReadError> {
    let snapshot = owner_todo::view(service)
        .await
        .snapshot
        .filter(|s| s.complete)
        .ok_or(ReadError(StatusCode::SERVICE_UNAVAILABLE, "preparing"))?;
    let (settings, _) = settings();
    let everyone = OwnerQuery::default();
    let got = compute(service, &snapshot, everyone.field(), None, &settings).await?;
    let mut missing = Vec::new();
    if !got.contacts_known {
        missing.push("接触と MTG の記録");
    }
    if got.drops.status != ProactiveStatus::Ready {
        missing.push("応募の減り方");
    }
    Ok(Flagged {
        deals: got
            .groups
            .into_iter()
            .flat_map(|g| g.rows)
            .filter(|r| !crate::flow::practice::exclude::is_out(&r.deal_id))
            .map(|r| (r.deal_id, r.reasons.iter().map(topic_of).collect()))
            .collect(),
        missing,
    })
}

async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    require_tester_or_admin(&state, &session).await?;
    let may_save = may_save(&state, &email);
    query.validate()?;
    let service = listings::service(&access)?;
    let (settings, settings_problems) = settings();
    let view = owner_todo::work_view(service).await;
    let Some(snapshot) = view.snapshot.filter(|s| s.complete) else {
        return Ok((
            [(header::CACHE_CONTROL, "private, no-store")],
            Json(json!({
                "status": if view.failed { "failed" } else { "preparing" },
                "writes_enabled": may_save,
            })),
        ));
    };
    let (owner, notice) = snapshot.selection(&query, &email);
    let Computed {
        day,
        zoom_status,
        zoom_last_success_at,
        drops,
        groups,
        ..
    } = compute(
        service,
        &snapshot,
        query.field(),
        owner.as_deref(),
        &settings,
    )
    .await?;
    let mut problems: Vec<String> = settings_problems;
    if let Some(notice) = notice {
        problems.push(notice.to_owned());
    }
    if drops.status != ProactiveStatus::Ready {
        problems.push(
            "応募の減り方はまだ読み込めていません（応募が急に減った案件の画面と同じ集計です）。"
                .into(),
        );
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({
            "status": "ready",
            "as_of": day.map(|d| d.to_string()),
            "writes_enabled": may_save,
            "applications_status": applications_status(&drops),
            "applications_period": drops.recent,
            "zoom_status": zoom_status,
            "zoom_last_success_at": zoom_last_success_at,
            "problems": problems,
            "groups": groups,
            "limit": settings.max_per_consultant,
            "settings": settings,
            "hubspot_portal_id": crate::hubspot::deep_link::hubspot_portal_id(),
            "refreshing": view.refreshing,
            "refresh_failed": view.failed,
        })),
    ))
}

#[derive(Deserialize)]
struct SaveRequest {
    operation_id: String,
    #[serde(default)]
    base: BTreeMap<String, Option<String>>,
    #[serde(default)]
    set: BTreeMap<String, Option<String>>,
}

fn save_error(status: StatusCode, code: &'static str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"code": code})),
    )
        .into_response()
}

fn valid_operation_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 次の手を保存する。`WEEKLY_REVIEW_WRITES_ENABLED` が無い・押せる人の一覧に無いときは、HubSpot にも台帳にも触らずに断る。
/// 開いているときは、案件管理の既存の書き込みの経路（`PATCH /api/crm/deals/{id}`）をそのまま呼ぶ。
async fn save(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path(deal_id): Path<String>,
    body: Bytes,
) -> Response {
    let email = match authorized_user(&state, &access, &session).await {
        Ok(email) => email,
        Err(denied) => return denied.into_response(),
    };
    if let Err(denied) = require_tester_or_admin(&state, &session).await {
        return denied.into_response();
    }
    if let Err(denied) = valid_id(&deal_id) {
        return denied.into_response();
    }
    // 栓: 閉じている・押せる人の一覧に無いときは、HubSpot も台帳も触らない。
    if !may_save(&state, &email) {
        return save_error(StatusCode::FORBIDDEN, "weekly_review_writes_disabled");
    }
    let request: SaveRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => return save_error(StatusCode::BAD_REQUEST, "invalid_json"),
    };
    if !valid_operation_id(&request.operation_id) {
        return save_error(StatusCode::BAD_REQUEST, "invalid_operation_id");
    }
    let only_action_fields = |keys: &BTreeMap<String, Option<String>>| {
        keys.keys().all(|key| ACTION_FIELDS.contains(&key.as_str()))
    };
    if request.set.is_empty()
        || !only_action_fields(&request.set)
        || !only_action_fields(&request.base)
    {
        return save_error(StatusCode::BAD_REQUEST, "invalid_fields");
    }
    if request
        .set
        .keys()
        .any(|key| !request.base.contains_key(key))
    {
        return save_error(StatusCode::BAD_REQUEST, "base_required");
    }
    let forwarded = json!({
        "operation_id": request.operation_id,
        "base": request.base,
        "set": request.set,
        "stage": Value::Null,
        "objects": Value::Null,
    });
    let Ok(request) = HttpRequest::builder()
        .method(Method::PATCH)
        .uri(format!("/api/crm/deals/{deal_id}"))
        .header(header::CONTENT_TYPE, "application/json")
        // 利用者からの要求は、このハンドラに入る前に CSRF を通っている。
        .header("x-requested-with", crate::CSRF_REQUESTED_WITH_VALUE)
        .body(Body::from(forwarded.to_string()))
    else {
        return save_error(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let mut request = request;
    request.extensions_mut().insert(session.clone());
    match crm_router()
        .clone()
        .with_state(state)
        .oneshot(request)
        .await
    {
        Ok(response) => response,
        Err(_) => save_error(StatusCode::BAD_GATEWAY, "crm_write_unavailable"),
    }
}

/// 既存の書き込みの経路（CRM の路由器）。書き込みの栓を開けたあとに初めて作る。
fn crm_router() -> &'static Router<Arc<AppState>> {
    static ROUTER: OnceLock<Router<Arc<AppState>>> = OnceLock::new();
    ROUTER.get_or_init(|| crate::crm::router(crate::crm::rbac::CrmAccess::from_env()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request as HttpRequest;
    use tower_sessions::{MemoryStore, Session};

    fn facts(
        flags: &[&str],
        days_left: Option<i64>,
        days_since_contact: Option<i64>,
        mtg_days: Option<i64>,
        applications_drop: Option<&str>,
    ) -> Facts {
        Facts {
            flags: flags.iter().map(|f| (*f).to_owned()).collect(),
            days_left,
            days_since_contact,
            mtg_days,
            mtg_known: true,
            applications_drop: applications_drop.map(str::to_owned),
            applications_few: None,
            stage: None,
            no_renewal_reason: false,
        }
    }

    fn candidate(id: &str, consultant: &str, facts: Facts) -> Candidate {
        Candidate {
            deal_id: id.into(),
            name: Some(format!("架空の採用支援{id}")),
            company: Some("架空の運輸".into()),
            consultant: Some(consultant.into()),
            facts,
            n_contact: Some(1),
            actionyotei: None,
            actionnaiyou: None,
        }
    }

    fn texts(reasons: &[Reason]) -> Vec<&str> {
        reasons.iter().map(|r| r.text.as_str()).collect()
    }

    fn points(reasons: &[Reason]) -> Vec<i64> {
        reasons.iter().map(|r| r.points).collect()
    }

    /// 仮の点数で、既存の値から理由が並ぶ（数字は既存の値のまま）。
    /// 理由と名札が、朝の知らせの用件に分かれる。知らない名札は「そのほか」に残す（落とさない）。
    #[test]
    fn reasons_are_sorted_into_topics() {
        let topics = |facts: Facts| -> Vec<Topic> {
            reasons(&facts, &Settings::default())
                .iter()
                .map(topic_of)
                .collect()
        };
        let flags = |f: &[&str]| f.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            topics(Facts {
                mtg_known: true,
                mtg_days: Some(45),
                days_since_contact: Some(40),
                days_left: Some(20),
                ..Default::default()
            }),
            [Topic::Mtg, Topic::Contact, Topic::Expiry]
        );
        assert_eq!(
            topics(Facts {
                flags: flags(&[
                    "接触の記録が無い",
                    "MTGの記録が見つからない",
                    "満了90日前でMTGが30日以上空いている",
                    "満了まで60日以内",
                    "満足度が4以下",
                    "知らない名札",
                ]),
                ..Default::default()
            }),
            [
                Topic::Contact,
                Topic::Mtg,
                Topic::Mtg,
                Topic::Expiry,
                Topic::Nps,
                Topic::Other
            ]
        );
    }

    #[test]
    fn reasons_come_from_existing_values() {
        let settings = Settings::default();
        let reasons = reasons(
            &facts(
                &["接触が30日を超えて空いている"],
                Some(52),
                Some(31),
                Some(45),
                Some("前の 8 週（9/28〜11/22）20 件 → 直近 4 週（11/23〜12/20）2 件（1 週あたり 前の 20%）"),
            ),
            &settings,
        );
        assert_eq!(
            texts(&reasons),
            vec![
                "応募が急に減った（前の 8 週（9/28〜11/22）20 件 → 直近 4 週（11/23〜12/20）2 件（1 週あたり 前の 20%））",
                "MTG が 45 日無い",
                "最後の接触から 31 日",
                "満了まで 52 日で継続のヨミが無い",
            ]
        );
        // 応募の減り 3・MTG 3・接触 2・満了 31〜60 日でヨミ無し 3
        assert_eq!(points(&reasons), vec![3, 3, 2, 3]);
    }

    /// 日数の理由を出した事実と同じ意味の名札は出さず、点も足さない（3 つの事実が 6 つにならない）。
    #[test]
    fn the_same_fact_is_not_shown_twice() {
        let settings = Settings::default();
        let reasons = reasons(
            &facts(
                &[
                    "接触が30日を超えて空いている",
                    "MTGが60日以上空いている",
                    "満了90日前でMTGが30日以上空いている",
                    "満了まで60日以内",
                    "採用目標の半分に届いていない",
                ],
                Some(52),
                Some(65),
                Some(65),
                None,
            ),
            &settings,
        );
        assert_eq!(
            texts(&reasons),
            vec![
                "MTG が 65 日無い",
                "最後の接触から 65 日",
                "満了まで 52 日で継続のヨミが無い",
                "採用目標の半分に届いていない",
            ]
        );
        assert_eq!(points(&reasons), vec![3, 2, 3, 1]);
    }

    /// 名札の種類ごとに点を持つ（満足度が 4 以下・接触の記録が無いは、接触 31 日より上）。
    #[test]
    fn flags_have_points_by_kind() {
        let settings = Settings::default();
        let out = reasons(
            &facts(
                &[
                    "満足度が4以下",
                    "接触の記録が無い",
                    "採用単価が同じ進捗の区分の1.5倍以上",
                    "担当が退職者のまま",
                ],
                None,
                None,
                None,
                None,
            ),
            &settings,
        );
        assert_eq!(points(&out), vec![4, 4, 1, 1]);
        // 接触が 31 日空いた案件（2 点）より、接触の記録が一度も無い案件（4 点）の方が重い。
        let gap = reasons(&facts(&[], None, Some(31), None, None), &settings);
        assert_eq!(points(&gap), vec![2]);
    }

    /// 継続のヨミはステージ名から読む。ヨミ無しは満了が近いほど重く、T・D ヨミは「継続に否定的」。
    #[test]
    fn renewal_yomi_is_read_from_the_stage_name() {
        let settings = Settings::default();
        let with_stage = |stage: &str, days_left: i64| {
            let mut f = facts(&[], Some(days_left), None, None, None);
            f.stage = Some(stage.to_owned());
            reasons(&f, &settings)
        };
        // ヨミ無し: 30 日以内 4 / 31〜60 日 3 / 61〜90 日 1
        assert_eq!(
            texts(&with_stage("定期3", 30)),
            vec!["満了まで 30 日で継続のヨミが無い"]
        );
        assert_eq!(points(&with_stage("定期3", 30)), vec![4]);
        assert_eq!(points(&with_stage("定期3", 31)), vec![3]);
        assert_eq!(points(&with_stage("定期3", 60)), vec![3]);
        assert_eq!(points(&with_stage("定期3", 61)), vec![1]);
        assert!(with_stage("定期3", 91).is_empty());
        // T ヨミは「継続に否定的」、D ヨミは「継続の見込みが低い」（点は同じ）。
        // 満了が中くらいまでは満了の理由を出さない。
        assert_eq!(
            texts(&with_stage(
                "Tヨミ：10％未満（継続に対して否定的意見、解約意向がある提案（10％未満））",
                20
            )),
            vec![
                "継続に否定的（Tヨミ：10％未満（継続に対して否定的意見、解約意向がある提案（10％未満）））"
            ]
        );
        assert_eq!(
            points(&with_stage("Tヨミ：10％未満", 20)),
            vec![4],
            "点は変えない"
        );
        assert_eq!(
            texts(&with_stage("Dヨミ：20％（継続意思不明だが提案中）", 40)),
            vec!["継続の見込みが低い（Dヨミ：20％（継続意思不明だが提案中））"]
        );
        assert_eq!(
            points(&with_stage("Dヨミ：20％（継続意思不明だが提案中）", 40)),
            vec![4],
            "点は変えない"
        );
        assert_eq!(
            texts(&with_stage("Ｄヨミ：20％", 40)),
            vec!["継続の見込みが低い（Ｄヨミ：20％）"]
        );
        // B ヨミまで進んだ案件は、満了が 60 日以内なら理由にしない（61 日以上先だけ 1 点）。
        assert!(with_stage("Bヨミ：80％", 40).is_empty());
        assert_eq!(
            texts(&with_stage("Bヨミ：80％", 70)),
            vec!["満了まで 70 日"]
        );
        assert_eq!(renewal_of(Some("Ｔヨミ")), Renewal::Negative);
        assert_eq!(renewal_of(Some("Dヨミ：20％")), Renewal::Low);
        assert_eq!(renewal_of(Some("Cヨミ：50％")), Renewal::Progress);
        assert_eq!(renewal_of(Some("継続MTG")), Renewal::None);
        assert_eq!(renewal_of(None), Renewal::None);
    }

    /// C・B ヨミに入っている案件は、「満了まで60日以内」の名札だけでも残さない。
    #[test]
    fn yomi_deals_do_not_stay_on_the_expiry_flag_alone() {
        let settings = Settings::default();
        let with_flag = |stage: &str| {
            let mut f = facts(&["満了まで60日以内"], Some(40), None, None, None);
            f.stage = Some(stage.to_owned());
            reasons(&f, &settings)
        };
        // C・B ヨミ: 満了の理由も名札も出さない（何も残らない）。
        assert!(with_flag("Cヨミ：50％（担当者の継続意思あり）").is_empty());
        assert!(with_flag("Bヨミ：80％（決裁者の継続意思あり）").is_empty());
        // T・D ヨミは「継続に否定的／見込みが低い」が出る（名札は 1 点で残る）。
        assert_eq!(
            texts(&with_flag("Tヨミ：10％未満")),
            vec!["継続に否定的（Tヨミ：10％未満）", "満了まで60日以内"]
        );
        // ヨミに入っていない案件は、満了の理由があるので名札は重ねない。
        let mut plain = facts(&["満了まで60日以内"], Some(40), None, None, None);
        plain.stage = Some("定期3".into());
        assert_eq!(
            texts(&reasons(&plain, &settings)),
            vec!["満了まで 40 日で継続のヨミが無い"]
        );
    }

    /// マーケ関連・紹介料・オプション系には「継続のヨミが無い」を付けない（早巻きには付ける）。
    #[test]
    fn marketing_and_option_deals_get_no_renewal_reason() {
        let settings = Settings::default();
        let with = |stage: &str, name: &str, stage_id: Option<&str>| {
            let mut f = facts(&[], Some(40), None, None, None);
            f.stage = Some(stage.to_owned());
            f.no_renewal_reason = no_renewal_reason(name, stage_id);
            reasons(&f, &settings)
        };
        // 早巻きは付ける
        assert_eq!(
            texts(&with(
                "継続_定期実施前（早巻き）",
                "架空の採用支援",
                Some("1281184160")
            )),
            vec!["満了まで 40 日で継続のヨミが無い"]
        );
        // マーケ関連・紹介料・オプション（求人追加・一次対応）は付けない
        for (stage, name, stage_id) in [
            ("マーケ関連", "架空の採用支援", Some("1278456227")),
            ("求人出稿完了", "9月分紹介料＿架空の会社", Some("52016155")),
            (
                "オプション（求人追加・一次対応）",
                "求人追加①＿架空の会社",
                Some("1049738304"),
            ),
            (
                "満了済オプション（一次対応・追加）",
                "一次対応＿架空の会社",
                Some("1281526627"),
            ),
        ] {
            assert!(
                with(stage, name, stage_id).is_empty(),
                "{stage} / {name} に継続のヨミ無しの理由が付いた"
            );
        }
        // ステージが読めないときは判定しない（既存の判定に任せる）
        assert!(!no_renewal_reason("架空の採用支援", None));
    }

    /// 満了日を過ぎた案件・応募が少ない案件・Zoom の開催記録を読めていないとき。
    #[test]
    fn expired_few_and_unknown_zoom_meetings() {
        let settings = Settings::default();
        // 満了日を過ぎている
        let expired = reasons(&facts(&[], Some(-5), None, None, None), &settings);
        assert_eq!(texts(&expired), vec!["満了日を 5 日過ぎている"]);
        assert_eq!(points(&expired), vec![4]);
        // 応募が少ない（proactive の few）
        let mut few = facts(&[], None, None, None, None);
        few.applications_few = Some("前の 8 週 5 件 → 直近 0 件".into());
        let few = reasons(&few, &settings);
        assert_eq!(
            texts(&few),
            vec!["応募が少ない（前の 8 週 5 件 → 直近 0 件）"]
        );
        assert_eq!(points(&few), vec![2]);
        // Zoom の開催記録を読めていない間は MTG の理由を出さない
        let mut unknown = facts(&["MTGが60日以上空いている"], None, None, Some(65), None);
        unknown.mtg_known = false;
        assert_eq!(
            texts(&reasons(&unknown, &settings)),
            vec!["MTGが60日以上空いている"],
            "読めていない間は日数で出さない（名札は既存の計算が立てたものだけ）"
        );
    }

    /// しきい値の境目（ちょうどは含める・超えるは含めない）と、記録が無いときの扱い。
    #[test]
    fn reason_thresholds_follow_the_settings() {
        let settings = Settings {
            mtg_gap_days: 30,
            contact_gap_days: 30,
            expiry_days: 90,
            ..Settings::default()
        };
        let keys = |f: &Facts| {
            reasons(f, &settings)
                .iter()
                .map(|r| r.key.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(&facts(&[], Some(90), Some(31), Some(30), None)),
            vec!["mtg_gap", "contact_gap", "expiry"]
        );
        assert!(keys(&facts(&[], Some(91), Some(30), Some(29), None)).is_empty());
        assert_eq!(
            keys(&facts(&[], None, None, None, Some("  "))),
            Vec::<String>::new(),
            "空の文面は理由にしない"
        );
        // しきい値を変えれば理由も変わる（設定で変えられる）。
        let strict = Settings {
            mtg_gap_days: 60,
            contact_gap_days: 10,
            expiry_days: 30,
            ..Settings::default()
        };
        assert_eq!(
            reasons(&facts(&[], Some(52), Some(31), Some(45), None), &strict)
                .iter()
                .map(|r| r.key.clone())
                .collect::<Vec<_>>(),
            vec!["contact_gap"]
        );
    }

    /// 理由の重さ → 満了の近さ。理由が無い案件は出さない。担当は名前の順。
    /// 件数の上限では切らない（画面が最初に出す件数で、残りも開ける）。
    #[test]
    fn rows_are_sorted_by_weight_then_expiry_and_every_row_is_kept() {
        let settings = Settings::default();
        let mut candidates = vec![
            // 担当 A: 軽い（満了 61〜90 日）・満了が遠い
            candidate(
                "201",
                "架空の担当A",
                facts(&[], Some(80), None, Some(29), None),
            ),
            // 担当 A: 重い（MTG と満了 30 日以内）・満了が近い
            candidate(
                "202",
                "架空の担当A",
                facts(&[], Some(10), None, Some(30), None),
            ),
            // 担当 A: 同じ重さ・満了が遠い
            candidate(
                "203",
                "架空の担当A",
                facts(&[], Some(80), None, Some(45), None),
            ),
            // 担当 A: 理由なし（出さない）
            candidate("204", "架空の担当A", Facts::default()),
            // 担当 B
            candidate(
                "301",
                "架空の担当B",
                facts(&["満足度が4以下"], None, None, None, None),
            ),
        ];
        // 担当 A に、軽い案件を 11 件足す（合計 14 件）。
        for id in 400..411 {
            candidates.push(candidate(
                &id.to_string(),
                "架空の担当A",
                facts(&["採用目標の半分に届いていない"], None, None, None, None),
            ));
        }
        let groups = review(candidates, &settings);
        assert_eq!(
            groups
                .iter()
                .map(|g| g.consultant.as_str())
                .collect::<Vec<_>>(),
            vec!["架空の担当A", "架空の担当B"]
        );
        let a = &groups[0];
        assert_eq!(a.total, 14, "理由のある案件の件数（上限では切らない）");
        assert_eq!(a.rows.len(), 14);
        assert_eq!(a.rows[0].deal_id, "202", "重い・満了が近い");
        assert_eq!(a.rows[1].deal_id, "203", "同じ重さなら満了が近い順");
        assert_eq!(a.rows[2].deal_id, "201", "軽い案件は後ろ");
        assert!(
            !a.rows.iter().any(|r| r.deal_id == "204"),
            "理由が無い案件は出さない"
        );
        assert_eq!(groups[1].total, 1);
        // 点数は理由の点数の合計。
        assert_eq!(a.rows[0].score, 3 + 4);
        assert_eq!(a.rows[2].score, 1);
    }

    /// 既存の計算の行から数字をそのまま写す（数え直さない）。
    #[test]
    fn candidate_copies_the_existing_row_values() {
        let row = json!({
            "deal_id": "101",
            "name": "架空の採用支援A",
            "consultant": "架空の担当A",
            "stage": "定期3",
            "flags": ["満了まで60日以内", "接触の記録が無い"],
            "days_left": 13,
            "days_since_contact": 1,
            "n_contact": 3,
            "mtg_days": 45,
        });
        let candidate = candidate_of(
            &row,
            Some("架空の運輸A"),
            Some("2026-10-21"),
            Some("電話"),
            Some("前の 8 週 20 件 → 直近 4 週 2 件"),
            Some("前の 8 週 5 件 → 直近 0 件"),
            true,
            Some("52016156"),
        );
        assert_eq!(candidate.deal_id, "101");
        assert_eq!(candidate.facts.days_left, Some(13));
        assert_eq!(candidate.facts.days_since_contact, Some(1));
        assert_eq!(candidate.facts.mtg_days, Some(45));
        assert_eq!(candidate.facts.stage.as_deref(), Some("定期3"));
        assert_eq!(candidate.n_contact, Some(3));
        assert_eq!(
            candidate.facts.flags,
            vec!["満了まで60日以内", "接触の記録が無い"]
        );
        assert_eq!(candidate.company.as_deref(), Some("架空の運輸A"));
        assert_eq!(candidate.actionyotei.as_deref(), Some("2026-10-21"));
        assert_eq!(candidate.actionnaiyou.as_deref(), Some("電話"));
        // 記録が無い・読めていない値は None のまま（0 にしない）。開催記録を読めていなければ false。
        let empty = candidate_of(
            &json!({"deal_id": "102"}),
            None,
            None,
            None,
            None,
            None,
            false,
            None,
        );
        assert_eq!(empty.facts, Facts::default());
        assert_eq!(empty.consultant, None);
    }

    /// 設定の JSON。読めないときは既定値に戻し、そのことを知らせる。
    #[test]
    fn settings_are_read_from_json_and_fall_back() {
        let (defaults, problems) = settings_from(None);
        assert_eq!(defaults, Settings::default());
        assert!(problems.is_empty());
        let (custom, problems) = settings_from(Some(
            r#"{"mtg_gap_days":45,"mtg_gap_points":5,"max_per_consultant":3}"#,
        ));
        assert_eq!(custom.mtg_gap_days, 45);
        assert_eq!(custom.mtg_gap_points, 5);
        assert_eq!(custom.max_per_consultant, 3);
        assert_eq!(custom.expiry_days, Settings::default().expiry_days);
        assert!(problems.is_empty());
        let (broken, problems) = settings_from(Some("{"));
        assert_eq!(broken, Settings::default());
        assert_eq!(problems.len(), 1);
        // 変な値は整える（0 件・負の点数で画面が壊れない）。
        let (fixed, _) = settings_from(Some(
            r#"{"max_per_consultant":0,"mtg_gap_points":-5,"expiry_days":-1}"#,
        ));
        assert_eq!(fixed.max_per_consultant, 1);
        assert_eq!(fixed.mtg_gap_points, 0);
        assert_eq!(fixed.expiry_days, 0);
        // 満了の区切りは入れ子のまま整える（近い ≤ 中くらい ≤ 90 日）。
        let (nested, _) = settings_from(Some(
            r#"{"expiry_days":90,"expiry_near_days":60,"expiry_mid_days":30}"#,
        ));
        assert_eq!(nested.expiry_near_days, 60);
        assert_eq!(nested.expiry_mid_days, 60);
    }

    /// 設定に知らない名前があれば、無視したまま黙らないで知らせる（画面の注意書きに出る）。
    #[test]
    fn unknown_setting_names_are_reported() {
        // 前の版の名前（expiry_points）は、エラーにならず無視されるが、知らせる。
        let (settings, problems) = settings_from(Some(r#"{"expiry_points":2,"mtg_gap_days":45}"#));
        assert_eq!(settings.mtg_gap_days, 45, "読める名前はそのまま使う");
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("expiry_points"), "{}", problems[0]);
        assert!(problems[0].contains(SETTINGS_ENV), "{}", problems[0]);
        // 知っている名前だけなら何も言わない。
        let (_, problems) = settings_from(Some(r#"{"mtg_gap_days":45}"#));
        assert!(problems.is_empty());
    }

    /// 設定の項目を足したときに、名前の表（`KNOWN_SETTINGS`）へ足し忘れたら落ちる。
    #[test]
    fn every_setting_name_is_known() {
        let value = serde_json::to_value(Settings::default()).expect("serialize");
        let object = value.as_object().expect("object");
        for key in object.keys() {
            assert!(
                KNOWN_SETTINGS.contains(&key.as_str()),
                "{key} が KNOWN_SETTINGS に無い"
            );
        }
        assert_eq!(object.len(), KNOWN_SETTINGS.len(), "表に余分な名前がある");
    }

    /// 保存の栓。`WEEKLY_REVIEW_WRITES_ENABLED` が無ければ・`1`/`true` 以外なら開かない。
    #[test]
    fn writes_are_off_unless_the_environment_variable_says_so() {
        for raw in [
            None,
            Some(""),
            Some("  "),
            Some("0"),
            Some("false"),
            Some("yes"),
            Some("on"),
        ] {
            assert!(!writes_enabled_from(raw), "{raw:?}");
        }
        for raw in [Some("1"), Some("true"), Some("TRUE"), Some(" 1 ")] {
            assert!(writes_enabled_from(raw), "{raw:?}");
        }
    }

    /// 環境変数を触る試験は 1 本ずつ動かす（並走すると、ほかの試験が外した栓を読んでしまう）。
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    async fn env_lock() -> tokio::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().await
    }

    async fn session(email: &str) -> Session {
        let session = Session::new(None, Arc::new(MemoryStore::default()), None);
        session.insert(SESSION_USER_KEY, email).await.unwrap();
        session
            .insert(SESSION_LOGIN_METHOD_KEY, LOGIN_METHOD_GOOGLE_OIDC)
            .await
            .unwrap();
        session
    }

    fn access() -> Access {
        Access {
            service: None,
            images: None,
            drive_listings: BTreeSet::new(),
            drive_config_error: None,
            snapshot_reader: None,
            snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
            resolved_jobs: Arc::new(tokio::sync::Mutex::new(BTreeMap::new())),
            moc_drive: Ok(None),
            moc_path: None,
        }
    }

    async fn save_request(state: Arc<AppState>, body: Value) -> (StatusCode, Value) {
        let session = session("tester@example.test").await;
        let mut request = HttpRequest::builder()
            .method(Method::POST)
            .uri("/api/job-copy/weekly-review/101/next-action")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-requested-with", crate::CSRF_REQUESTED_WITH_VALUE)
            .body(Body::from(body.to_string()))
            .unwrap();
        request.extensions_mut().insert(session);
        let response = router()
            .layer(Extension(access()))
            .with_state(state)
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn state_with_fake_hubspot() -> (
        Arc<AppState>,
        Arc<crate::consulting_sync::fake_hubspot::FakeHubSpot>,
    ) {
        let mut state = super::super::integration_tests::moc_state();
        let (fake, client) = crate::consulting_sync::fake_hubspot::start(Default::default()).await;
        let inner = Arc::get_mut(&mut state).unwrap();
        inner.crm_hubspot = Some(Arc::new(client));
        inner.config.consulting_testers =
            crate::auth::consulting_testers::ConsultingTesters::from_list("tester@example.test");
        inner.config.flow_writers =
            crate::auth::flow_writers::FlowWriters::from_list("tester@example.test");
        (state, fake)
    }

    fn body() -> Value {
        json!({
            "operation_id": "weekly-review-1",
            "base": {"actionyotei": null, "actionnaiyou": null},
            "set": {"actionyotei": "2027-01-08", "actionnaiyou": "call"},
        })
    }

    /// 栓が閉じているときは、HubSpot に 1 回も飛ばずに断る（保存は起きない）。
    #[tokio::test]
    async fn saving_is_refused_without_the_environment_variable() {
        let _guard = env_lock().await;
        let (state, fake) = state_with_fake_hubspot().await;
        std::env::remove_var(WRITES_ENV);
        let (status, body) = save_request(state, body()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["code"], "weekly_review_writes_disabled");
        assert!(
            fake.paths().is_empty(),
            "HubSpot に何も送っていない: {:?}",
            fake.paths()
        );
    }

    /// 栓が開いていても、押せる人の一覧に無ければ (管理者でも)、HubSpot に 1 回も飛ばずに断る。
    #[tokio::test]
    async fn saving_is_refused_for_people_not_on_the_list() {
        let _guard = env_lock().await;
        std::env::set_var(WRITES_ENV, "1");
        for list in ["", "other@example.test", "tester@example.test,oops"] {
            for admin in [false, true] {
                let (mut state, fake) = state_with_fake_hubspot().await;
                let inner = Arc::get_mut(&mut state).unwrap();
                inner.config.flow_writers = crate::auth::flow_writers::FlowWriters::from_list(list);
                if admin {
                    inner.config.consulting_testers = Default::default();
                    inner.config.admin_emails = vec!["tester@example.test".into()];
                }
                assert!(!may_save(&state, "tester@example.test"), "{list:?}");
                let (status, body) = save_request(state, body()).await;
                assert_eq!(
                    (status, &body["code"]),
                    (
                        StatusCode::FORBIDDEN,
                        &json!("weekly_review_writes_disabled")
                    ),
                    "{list:?} {admin}"
                );
                assert!(fake.paths().is_empty(), "{list:?} {admin}");
            }
        }
        // 一覧にいても、栓が閉じていれば保存できない
        let (state, _) = state_with_fake_hubspot().await;
        assert!(may_save(&state, "tester@example.test"));
        std::env::remove_var(WRITES_ENV);
        assert!(!may_save(&state, "tester@example.test"));
    }

    /// 栓が開いていても、CRM の既存の栓が閉じていれば保存は起きない（既存の経路をそのまま通す）。
    #[tokio::test]
    async fn saving_goes_through_the_existing_write_path_and_keeps_its_gate() {
        let _guard = env_lock().await;
        let (state, fake) = state_with_fake_hubspot().await;
        std::env::set_var(WRITES_ENV, "1");
        std::env::remove_var("CRM_WRITES_ENABLED");
        std::env::remove_var("CRM_WRITE_DEAL_ALLOWLIST");
        let (status, body) = save_request(state, body()).await;
        std::env::remove_var(WRITES_ENV);
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body["error"], "writes_disabled",
            "既存の経路の応答がそのまま返る"
        );
        assert!(
            fake.paths().is_empty(),
            "HubSpot に何も送っていない: {:?}",
            fake.paths()
        );
    }

    /// 次の手以外の項目は、この口からは書けない。
    #[tokio::test]
    async fn only_the_next_action_fields_can_be_written() {
        let _guard = env_lock().await;
        let (state, fake) = state_with_fake_hubspot().await;
        std::env::set_var(WRITES_ENV, "1");
        for (body, code) in [
            (
                json!({"operation_id": "weekly-review-1", "base": {"teian": null}, "set": {"teian": "x"}}),
                "invalid_fields",
            ),
            (
                json!({"operation_id": "weekly-review-1", "base": {}, "set": {"actionyotei": "2027-01-08"}}),
                "base_required",
            ),
            (
                json!({"operation_id": "short", "base": {}, "set": {"actionyotei": "2027-01-08"}}),
                "invalid_operation_id",
            ),
            (
                json!({"set": {"actionyotei": "2027-01-08"}}),
                "invalid_json",
            ),
        ] {
            let (status, answer) = save_request(state.clone(), body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{code}");
            assert_eq!(answer["code"], code);
        }
        std::env::remove_var(WRITES_ENV);
        assert!(
            fake.paths().is_empty(),
            "HubSpot に何も送っていない: {:?}",
            fake.paths()
        );
    }

    /// CSRF の規則は案件管理のほかの書き込みと同じ（ヘッダーの無い書き込みは通さない）。
    #[tokio::test]
    async fn saving_needs_the_csrf_header() {
        let _guard = env_lock().await;
        let (state, _fake) = state_with_fake_hubspot().await;
        std::env::set_var(WRITES_ENV, "1");
        let session = session("tester@example.test").await;
        let mut request = HttpRequest::builder()
            .method(Method::POST)
            .uri("/api/job-copy/weekly-review/101/next-action")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body().to_string()))
            .unwrap();
        request.extensions_mut().insert(session);
        let response = router()
            .layer(Extension(access()))
            .with_state(state)
            .oneshot(request)
            .await
            .unwrap();
        std::env::remove_var(WRITES_ENV);
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}
