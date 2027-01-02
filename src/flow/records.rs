//! HubSpot に項目を作らず HR_HR 側に持つ記録 (監査 Turso の `flow_records`)。
//!
//! 決まりの表では、項目名のかわりに `record:first_mtg_date` のように書く。日付の元
//! (`"date": {"from": "property", "property": "record:first_mtg_date"}`) にも、条件 (`empty` / `not_empty` など) にも使える。
//! 周回が記録を取引の値に混ぜる ([`attach`]) ので、判定の側は HubSpot の項目と同じに扱う。

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use super::detect::FlowRecord;
use super::order::form_record::FlowOrderFormValues;
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;
use crate::db::turso_http::{ToSqlTurso, TursoDb};

/// 決まりの表で記録を指すときの頭
pub const PREFIX: &str = "record:";
/// 初回 MTG の予定日 (取引に 1 つ、`YYYY-MM-DD`)
pub const FIRST_MTG_DATE: &str = "first_mtg_date";
/// 掲載前の確認をした日 (取引 + 求人ごと、`YYYY-MM-DD`)
pub const PREPUBLISH_OK: &str = "prepublish_ok";
/// 掲載前の確認で「直しが要る」と入れた日 (取引 + 求人ごと、`YYYY-MM-DD`)。[`PREPUBLISH_OK`] が入るまで効く (D318、仮)
pub const PREPUBLISH_FIX: &str = "prepublish_fix";
/// 申込書を送った日 (取引に 1 つ、`YYYY-MM-DD`)。送り直したら上書きする。J10c (返事の確かめ) の日の元
pub const ORDER_SENT: &str = "order_sent";

/// 申込書が返った日 (取引に 1 つ、`YYYY-MM-DD`、今日まで)。CloudSign を読めなくても J13 を出す日の元 (D184、[`super::hand`])
pub const ORDER_RETURNED: &str = "order_returned";
/// 人が画面で選んだ申込書の PDF から読み、確かめた値 (取引に 1 つ、[`FlowOrderFormValues`] の JSON)。PDF は残さない
pub const ORDER_FORM: &str = "order_form";
/// 入金の印 (計上の取引に 1 つ、[`PAID`] か [`NOT_PAID`]。D185)。入れるのは経理 (J16d の担当) と管理者
pub const PAYMENT_CHECK: &str = "payment_check";
/// 入金を確かめた
pub const PAID: &str = "paid";
/// まだ入っていない
pub const NOT_PAID: &str = "not_paid";

/// 初回 MTG の開始日時 (取引に 1 つ、日本時間の `YYYY-MM-DDTHH:MM`)。会議と案内の文を作るもと。
/// [`FIRST_MTG_DATE`] を入れると案内の「やること」が消えるので、日時だけを先に持てるように分けてある (D100)
pub const FIRST_MTG_AT: &str = "first_mtg_at";
/// キャンセルの承認 (取引に 1 つ、[`CancelApproval`] の JSON。D102)。入れた人と時刻は記録の `by` / `at`
pub const CANCEL_APPROVAL: &str = "cancel_approval";

/// 契約のキャンセルの相談 (納品管理の取引に 1 つ、[`CancelRequest`] の JSON。D286、[`super::cancel`])
pub const CANCEL_REQUEST: &str = "cancel_request";
/// 相談への CS マネージャーの答え ([`CancelDecision`] の JSON)
pub const CANCEL_OK_MANAGER: &str = "cancel_ok_manager";
/// 相談への事業部長の答え (返金があるときだけ。[`CancelDecision`] の JSON)
pub const CANCEL_OK_HEAD: &str = "cancel_ok_head";
/// 解除合意書を送った日・返った日・合意書に書いた返金日 (`YYYY-MM-DD`)
pub const CANCEL_DOC_SENT: &str = "cancel_doc_sent";
pub const CANCEL_DOC_RETURNED: &str = "cancel_doc_returned";
/// 合意書は出さない、と決めた理由 (人が書いた文のまま。だれが・いつは記録の `by` / `at`。D290)
pub const CANCEL_DOC_SKIPPED: &str = "cancel_doc_skipped";
/// この契約の分と人が確かめた、計上のキャンセルの取引の番号 (2 件以上は `,` でつなぐ)
pub const CANCEL_BOOKING: &str = "cancel_booking";
/// 続きの契約があるので納品管理を閉じない、と決めた理由 (人が書いた文のまま)
pub const CANCEL_KEPT: &str = "cancel_kept";
pub const CANCEL_REFUND_DUE: &str = "cancel_refund_due";
/// 返金したか、ほかの請求と相殺した ([`CancelRefunded`] の JSON)
pub const CANCEL_REFUNDED: &str = "cancel_refunded";

/// 契約のキャンセルの流れの記録か (計上の取引に付く [`CANCEL_APPROVAL`] は入らない)
pub fn is_cancel_kind(kind: &str) -> bool {
    [
        CANCEL_REQUEST,
        CANCEL_OK_MANAGER,
        CANCEL_OK_HEAD,
        CANCEL_DOC_SENT,
        CANCEL_DOC_RETURNED,
        CANCEL_DOC_SKIPPED,
        CANCEL_BOOKING,
        CANCEL_KEPT,
        CANCEL_REFUND_DUE,
        CANCEL_REFUNDED,
    ]
    .contains(&kind)
}

/// 商談の前日の確認で確かめた商談の日 (取引に 1 つ、`YYYY-MM-DD`)。今の商談日と同じ間だけ J07 が消え、
/// 商談日が変われば前の確認は効かない (D112)
pub const MEETING_CONFIRMED: &str = "meeting_confirmed";

/// 記録の種類。増やすときはここに 1 行足す
pub struct RecordKind {
    pub kind: &'static str,
    /// 求人ごとに 1 つ (`sub_id` に求人の ID)。false なら取引に 1 つ
    pub per_listing: bool,
    /// 契約ごとに入れ直す記録の、前の契約のものかの見分け方 (D171・D182)。None はずっと使う記録
    renews: Option<Renews>,
    check: fn(&str) -> bool,
    /// 形が違うときに人に見せる文
    message: &'static str,
}

/// リクロジ受注管理_商談の A ヨミ
pub(super) const A_YOMI: &str = "52035891";

/// 記録が前の契約のものになる時点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Renews {
    /// このステージに入ったとき。少し前 ([`SAME_CONTRACT_DAYS`]) に入れた記録は今の契約のもの
    AtStage(&'static str),
    /// 記録の後に成約か納品管理へ入ったとき。ヨミの行き来では変わらない (D182)
    AtClose,
}

/// リクロジ_納品管理の運用MTG実施前
pub(crate) const BEFORE_FIRST_MTG: &str = "52016153";
/// ステージに入る少し前に入れた記録は、今の契約のものとみなす (仮)
const SAME_CONTRACT_DAYS: i64 = 14;

const DATE_MESSAGE: &str = "日付は YYYY-MM-DD で入れてください";

const PAST_DATE_MESSAGE: &str = "今日までの日付（YYYY-MM-DD）で入れてください";

const KINDS: &[RecordKind] = &[
    RecordKind {
        kind: FIRST_MTG_DATE,
        per_listing: false,
        renews: Some(Renews::AtStage(BEFORE_FIRST_MTG)),
        check: is_date,
        message: DATE_MESSAGE,
    },
    RecordKind {
        kind: PREPUBLISH_OK,
        per_listing: true,
        renews: None,
        check: is_date,
        message: DATE_MESSAGE,
    },
    RecordKind {
        kind: PREPUBLISH_FIX,
        per_listing: true,
        renews: None,
        check: is_date,
        message: DATE_MESSAGE,
    },
    RecordKind {
        kind: FIRST_MTG_AT,
        per_listing: false,
        renews: Some(Renews::AtStage(BEFORE_FIRST_MTG)),
        check: |s| date_time(s).is_some(),
        message: "日時は YYYY-MM-DDTHH:MM で入れてください",
    },
    RecordKind {
        kind: CANCEL_APPROVAL,
        per_listing: false,
        renews: None,
        check: |s| {
            CancelApproval::parse(s).is_some_and(|a| a.approved_on <= today())
        },
        message: "承認した人（50 字まで）・承認した日（今日まで）・理由（500 字まで）を全部入れてください",
    },
    RecordKind {
        kind: MEETING_CONFIRMED,
        per_listing: false,
        renews: None,
        check: is_date,
        message: DATE_MESSAGE,
    },
    RecordKind {
        kind: ORDER_SENT,
        per_listing: false,
        renews: Some(Renews::AtClose),
        check: is_date,
        message: DATE_MESSAGE,
    },
    RecordKind {
        kind: ORDER_RETURNED,
        per_listing: false,
        renews: Some(Renews::AtClose),
        check: |s| is_date(s) && s <= today().as_str(),
        message: "返った日は今日までの日付（YYYY-MM-DD）で入れてください",
    },
    RecordKind {
        kind: ORDER_FORM,
        per_listing: false,
        renews: Some(Renews::AtClose),
        check: |s| FlowOrderFormValues::parse(s).is_some(),
        message: "申込書の値の形が正しくありません（文字は 100 字まで、月数は 120 まで、明細は 5 行まで、終了日は開始日以降）",
    },
    RecordKind {
        kind: PAYMENT_CHECK,
        per_listing: false,
        renews: None,
        check: |s| [PAID, NOT_PAID].contains(&s),
        message: "入金は「確かめた」か「まだ入っていない」で入れてください",
    },
    RecordKind {
        kind: CANCEL_REQUEST,
        per_listing: false,
        renews: None,
        check: |s| CancelRequest::parse(s).is_some_and(|r| r.asked_on <= today()),
        message: "理由（500 字まで）・返金の有無・申し出の日（今日まで）を入れてください。返金ありなら額も要ります",
    },
    RecordKind {
        kind: CANCEL_OK_MANAGER,
        per_listing: false,
        renews: None,
        check: |s| CancelDecision::parse(s).is_some(),
        message: "承認か見送りを選んでください（ひとことは 500 字まで）",
    },
    RecordKind {
        kind: CANCEL_OK_HEAD,
        per_listing: false,
        renews: None,
        check: |s| CancelDecision::parse(s).is_some(),
        message: "承認か見送りを選んでください（ひとことは 500 字まで）",
    },
    RecordKind {
        kind: CANCEL_DOC_SENT,
        per_listing: false,
        renews: None,
        check: |s| is_date(s) && s <= today().as_str(),
        message: PAST_DATE_MESSAGE,
    },
    RecordKind {
        kind: CANCEL_DOC_RETURNED,
        per_listing: false,
        renews: None,
        check: |s| is_date(s) && s <= today().as_str(),
        message: PAST_DATE_MESSAGE,
    },
    RecordKind {
        kind: CANCEL_DOC_SKIPPED,
        per_listing: false,
        renews: None,
        check: is_reason,
        message: "合意書を出さない理由を 500 字までで入れてください",
    },
    RecordKind {
        kind: CANCEL_BOOKING,
        per_listing: false,
        renews: None,
        check: |s| s.split(',').count() <= 10 && s.split(',').all(is_id),
        message: "計上の取引の番号を 10 件までで入れてください",
    },
    RecordKind {
        kind: CANCEL_KEPT,
        per_listing: false,
        renews: None,
        check: is_reason,
        message: "閉じない理由を 500 字までで入れてください",
    },
    RecordKind {
        kind: CANCEL_REFUND_DUE,
        per_listing: false,
        renews: None,
        check: is_date,
        message: DATE_MESSAGE,
    },
    RecordKind {
        kind: CANCEL_REFUNDED,
        per_listing: false,
        renews: None,
        check: |s| CancelRefunded::parse(s).is_some_and(|r| r.on <= today()),
        message: "返金か相殺かと、その日（今日まで）を入れてください",
    },
];

/// `YYYY-MM-DDTHH:MM` (秒や時差は受け取らない)
pub fn date_time(s: &str) -> Option<chrono::NaiveDateTime> {
    (s.len() == 16)
        .then(|| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").ok())
        .flatten()
}

/// キャンセルの承認 (誰が・いつ・理由)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelApproval {
    pub approver: String,
    /// 承認した日 (`YYYY-MM-DD`)
    pub approved_on: String,
    pub reason: String,
}

impl CancelApproval {
    pub fn parse(s: &str) -> Option<Self> {
        let v: Self = serde_json::from_str(s).ok()?;
        let len = |s: &str, max: usize| (1..=max).contains(&s.trim().chars().count());
        (len(&v.approver, 50) && is_date(&v.approved_on) && len(&v.reason, 500)).then_some(v)
    }
}

/// 契約のキャンセルの相談 (CS が入れる)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelRequest {
    pub reason: String,
    pub refund: bool,
    /// 返金の額 (円)。返金ありのときだけ
    pub amount: Option<u64>,
    /// お客様の申し出の日 (`YYYY-MM-DD`)
    pub asked_on: String,
    /// お客様の希望 (空でもよい)
    pub wish: String,
}

impl CancelRequest {
    pub fn parse(s: &str) -> Option<Self> {
        let v: Self = serde_json::from_str(s).ok()?;
        let money = match v.amount {
            Some(n) => v.refund && n > 0,
            None => !v.refund,
        };
        ((1..=500).contains(&v.reason.trim().chars().count())
            && v.wish.chars().count() <= 500
            && money
            && is_date(&v.asked_on))
        .then_some(v)
    }
}

/// 相談への答え。何に答えたか (申し出の日・返金の有無と額) を控え、相談が直されたら効かなくする
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelDecision {
    /// `approve` (承認) か `decline` (見送り)
    pub decision: String,
    pub note: String,
    pub asked_on: String,
    pub refund: bool,
    pub amount: Option<u64>,
}

impl CancelDecision {
    pub fn parse(s: &str) -> Option<Self> {
        let v: Self = serde_json::from_str(s).ok()?;
        (["approve", "decline"].contains(&v.decision.as_str()) && v.note.chars().count() <= 500)
            .then_some(v)
    }

    pub fn approved(&self) -> bool {
        self.decision == "approve"
    }

    /// 今の相談への答えか
    pub fn answers(&self, r: &CancelRequest) -> bool {
        (&self.asked_on, self.refund, self.amount) == (&r.asked_on, r.refund, r.amount)
    }
}

/// 返金したか、ほかの請求と相殺した
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelRefunded {
    pub on: String,
    /// `refunded` (返金した) か `offset` (相殺した)
    pub how: String,
}

impl CancelRefunded {
    pub fn parse(s: &str) -> Option<Self> {
        let v: Self = serde_json::from_str(s).ok()?;
        (is_date(&v.on) && ["refunded", "offset"].contains(&v.how.as_str())).then_some(v)
    }
}

/// 日本時間の今日 (`YYYY-MM-DD`)
fn today() -> String {
    let now = chrono::Utc::now().with_timezone(&super::detect::jst());
    now.format("%Y-%m-%d").to_string()
}

fn is_reason(s: &str) -> bool {
    (1..=500).contains(&s.trim().chars().count())
}

fn is_date(s: &str) -> bool {
    s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

pub fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn kind(name: &str) -> Option<&'static RecordKind> {
    KINDS.iter().find(|k| k.kind == name)
}

/// 取引の今の契約がいつ始まったか ([`is_previous_contract`] の材料)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContractFrom {
    /// 今のステージと、そこに入った時刻
    pub stage: String,
    pub entered: Option<DateTime<FixedOffset>>,
    /// 最後に成約か納品管理へ入った時刻。無い・まだ読めていなければ None
    pub closed: Option<DateTime<FixedOffset>>,
}

impl ContractFrom {
    pub fn of(r: &FlowRecord) -> Self {
        let closed = r.prop(super::detect::CONTRACT_CLOSED_AT);
        Self {
            stage: r.stage.clone(),
            entered: super::detect::current_stage_entered(r),
            closed: closed.and_then(super::detect::parse_hubspot_time),
        }
    }
}

/// 今の契約より前に入れた記録か (D171・D182)。記録の時は、入れた時刻と記録の日付の遅い方。
///
/// - 申込書を送った日・返った日: 記録の後に、取引が成約か納品管理へ入ったことがあれば、前の契約のもの
/// - 初回 MTG の予定日・日時: 運用MTG実施前に入るより [`SAME_CONTRACT_DAYS`] 日を超えて前なら、前の契約のもの
///
/// 時刻を読めない・確かめられないときは、これまでどおり記録があるとみなす
pub fn is_previous_contract(v: &FlowRecordValue, from: &ContractFrom) -> bool {
    let Some(at) = super::detect::parse_hubspot_time(&v.at) else {
        return false;
    };
    let day = (v.value.get(..10)).and_then(super::detect::parse_hubspot_time);
    let last = day.map_or(at, |d| d.max(at));
    match kind(&v.kind).and_then(|k| k.renews) {
        Some(Renews::AtStage(stage)) => {
            let days = chrono::Duration::days(SAME_CONTRACT_DAYS);
            from.stage == stage && from.entered.is_some_and(|e| last + days < e)
        }
        Some(Renews::AtClose) => from.closed.is_some_and(|c| last < c),
        None => false,
    }
}

/// 前の契約のものかを、成約・納品管理へ入った日時で見分ける記録か
pub fn renews_at_close(kind_name: &str) -> bool {
    kind(kind_name).is_some_and(|k| k.renews == Some(Renews::AtClose))
}

/// 契約ごとに入れ直す記録を指す項目名か
pub fn is_per_contract_property(property: &str) -> bool {
    (property.strip_prefix(PREFIX).and_then(kind)).is_some_and(|k| k.renews.is_some())
}

/// 記録の種類の全部
pub fn kinds() -> &'static [RecordKind] {
    KINDS
}

/// 決まりの表の項目名が記録を指すか
pub fn is_record_property(property: &str) -> bool {
    property.starts_with(PREFIX)
}

/// 記録 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowRecordValue {
    pub deal_id: String,
    pub kind: String,
    /// 求人ごとの記録なら求人の ID。取引に 1 つの記録は空
    pub sub_id: String,
    pub value: String,
    pub by: String,
    pub at: String,
}

fn row(r: HashMap<String, Value>) -> FlowRecordValue {
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    FlowRecordValue {
        deal_id: s("deal_id"),
        kind: s("kind"),
        sub_id: s("sub_id"),
        value: s("value"),
        by: s("by_email"),
        at: s("at"),
    }
}

/// 取引 1 件の記録
pub async fn of_deal(audit: &AuditDb, deal_id: &str) -> Result<Vec<FlowRecordValue>, String> {
    let deal_id = deal_id.to_string();
    blocking(audit, move |t| {
        t.query(
            "SELECT deal_id, kind, sub_id, value, by_email, at FROM flow_records WHERE deal_id = ?1 AND value <> '' ORDER BY kind, sub_id",
            &[&deal_id],
        )
        .map(|rows| rows.into_iter().map(row).collect())
    })
    .await
}

/// 1 つの種類の、全部の取引の記録
pub async fn of_kind(audit: &AuditDb, kind: &'static str) -> Result<Vec<FlowRecordValue>, String> {
    blocking(audit, move |t| {
        t.query(
            "SELECT deal_id, kind, sub_id, value, by_email, at FROM flow_records WHERE kind = ?1 AND value <> ''",
            &[&kind],
        )
        .map(|rows| rows.into_iter().map(row).collect())
    })
    .await
}

/// 周回が使う全部の記録
pub async fn all(audit: &AuditDb) -> Result<Vec<FlowRecordValue>, String> {
    blocking(audit, |t| {
        t.query(
            "SELECT deal_id, kind, sub_id, value, by_email, at FROM flow_records WHERE value <> ''",
            &[],
        )
        .map(|rows| rows.into_iter().map(row).collect())
    })
    .await
}

/// 記録の形を確かめる (人に見せる文を返す)
pub fn validate(
    deal_id: &str,
    kind_name: &str,
    sub_id: &str,
    value: &str,
) -> Result<&'static RecordKind, SaveError> {
    let bad = |m: &str| Err(SaveError::Invalid(m.into()));
    let value = value.trim();
    let Some(k) = kind(kind_name) else {
        return bad("この種類の記録はありません");
    };
    if !is_id(deal_id) {
        return bad("取引の番号が正しくありません");
    }
    if k.per_listing != is_id(sub_id) || (!k.per_listing && !sub_id.is_empty()) {
        return bad("求人の番号が正しくありません");
    }
    if !value.is_empty() && !(k.check)(value) {
        return bad(k.message);
    }
    Ok(k)
}

/// 直した跡の行の印: 跡は残したが、ほかの人が先に変えていて書けなかった
pub const UNSAVED: &str = "unsaved";

/// 記録を入れる (空の値なら取り消す。行は空の値で残し、だれがいつ取り消したかを残す)。
///
/// - `base` は画面で見ていた値 (無ければ空)。今の値と違えば [`SaveError::Conflict`] で、書かない
/// - 前と後の値を `activity_logs` に先に 1 行残す。残せなければ何も変えない
/// - 同時に直した人がいて書けなかったら、その行に「書けなかった」の印 ([`UNSAVED`]) を付ける
pub async fn save(
    audit: &AuditDb,
    deal_id: &str,
    kind_name: &str,
    sub_id: &str,
    value: &str,
    base: Option<&str>,
    who: &Who,
) -> Result<(), SaveError> {
    save_over(audit, deal_id, kind_name, sub_id, value, base, who, None).await
}

/// [`save`] と同じ。`previous` は、前の契約で入れた記録があるときの、それを入れた時刻 ([`FlowRecordValue::at`])。
/// 画面には出ていない記録なので、まだその記録のままなら、同じ日付でも今の時刻で入れ直す。
/// 入れ直さないと、画面には入ったと出るのに、前の契約の記録のまま残る
#[allow(clippy::too_many_arguments)]
pub async fn save_over(
    audit: &AuditDb,
    deal_id: &str,
    kind_name: &str,
    sub_id: &str,
    value: &str,
    base: Option<&str>,
    who: &Who,
    previous: Option<&str>,
) -> Result<(), SaveError> {
    let previous = previous.map(String::from);
    let kind = validate(deal_id, kind_name, sub_id, value)?.kind;
    let (deal, sub, value, base, who, a) = (
        deal_id.to_string(),
        sub_id.to_string(),
        value.trim().to_string(),
        base.map(|b| b.trim().to_string()),
        who.clone(),
        audit.clone(),
    );
    let saved = blocking(audit, move |t| {
        let rows = t.query(
            "SELECT value, at FROM flow_records WHERE deal_id = ?1 AND kind = ?2 AND sub_id = ?3",
            &[&deal, &kind, &sub],
        )?;
        let text = |k: &str| rows.first().and_then(|r| r.get(k)).and_then(Value::as_str);
        let before = text("value").unwrap_or_default().to_string();
        let renew = previous.is_some() && previous.as_deref() == text("at");
        if !renew && before == value {
            return Ok(true);
        }
        if !renew && base.is_some_and(|b| b != before) {
            return Ok(false);
        }
        // `op` は、書けなかったときに自分の行だけへ印を付けるため
        let mut meta = json!({
            "kind": kind, "sub_id": sub, "before": before, "after": value,
            "op": crate::audit::new_uuid(),
        });
        let trail = meta.to_string();
        if !crate::audit::dao::insert_activity(
            &a,
            &who.account_id,
            &who.session_id,
            "flow_record",
            "deal",
            &deal,
            &trail,
        ) {
            return Err("activity".into());
        }
        // 読んでから書くまでの間に別の人が変えていたら書かない
        let written = t.query(
            "INSERT INTO flow_records (deal_id, kind, sub_id, value, by_email, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(deal_id, kind, sub_id) DO UPDATE SET value = excluded.value, by_email = excluded.by_email, at = excluded.at \
             WHERE flow_records.value = ?7 RETURNING value",
            &[&deal, &kind, &sub, &value, &who.email, &crate::audit::now_iso8601(), &before],
        )
        .map(|r| !r.is_empty())?;
        if !written {
            meta[UNSAVED] = json!(true);
            // 印を付けられなくても、書けなかったことの知らせ方は変えない
            if let Err(e) = t.execute(
                "UPDATE activity_logs SET meta = ?1 \
                 WHERE event_type = 'flow_record' AND target_id = ?2 AND meta = ?3",
                &[&meta.to_string(), &deal, &trail],
            ) {
                tracing::warn!("flow: 書けなかった記録の跡に印を付けられませんでした: {e}");
            }
        }
        Ok(written)
    })
    .await
    .map_err(SaveError::Unavailable)?;
    if saved {
        Ok(())
    } else {
        Err(SaveError::Conflict)
    }
}

/// まとめて入れる入金の印 1 つ
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaymentMark {
    pub deal_id: String,
    /// [`PAID`] / [`NOT_PAID`]。空なら取り消し
    pub value: String,
    /// 画面で見ていた値 (無ければ空)。今の値と違う請求には書かない
    pub base: String,
}

/// 入金の印をまとめて入れる (D188)。返すのは入った取引の番号。ほかの人が先に変えていた請求は入らない。
/// 請求の数にかかわらず、Turso へは読み取り 1 回と書き込み 2〜3 文 (跡 1 文、前の値・後の値の組ごとに 1 文)
pub async fn save_payment_marks(
    audit: &AuditDb,
    marks: Vec<PaymentMark>,
    who: &Who,
) -> Result<Vec<String>, SaveError> {
    for m in &marks {
        validate(&m.deal_id, PAYMENT_CHECK, "", &m.value)?;
    }
    let who = who.clone();
    blocking(audit, move |t| save_marks(t, &marks, &who))
        .await
        .map_err(SaveError::Unavailable)
}

fn save_marks(t: &TursoDb, marks: &[PaymentMark], who: &Who) -> Result<Vec<String>, String> {
    // `from` から後の番号の「?」を n 個
    let holes = |from: usize, n: usize| {
        let list: Vec<String> = (from..from + n).map(|i| format!("?{i}")).collect();
        list.join(", ")
    };
    let ids: Vec<&dyn ToSqlTurso> = marks.iter().map(|m| &m.deal_id as _).collect();
    let rows = t.query(
        &format!(
            "SELECT deal_id, value FROM flow_records \
             WHERE kind = '{PAYMENT_CHECK}' AND sub_id = '' AND deal_id IN ({})",
            holes(1, ids.len())
        ),
        &ids,
    )?;
    let text = |r: &HashMap<String, Value>, k: &str| {
        r.get(k).and_then(Value::as_str).unwrap_or("").to_string()
    };
    let now: HashMap<String, String> = (rows.iter())
        .map(|r| (text(r, "deal_id"), text(r, "value")))
        .collect();
    let before = |m: &PaymentMark| now.get(&m.deal_id).map_or("", String::as_str);
    // もうその値なら、書かずに入ったことにする (押し直し)
    let mut saved: Vec<String> = (marks.iter())
        .filter(|m| before(m) == m.value)
        .map(|m| m.deal_id.clone())
        .collect();
    let mut groups: BTreeMap<(&str, &str), Vec<&PaymentMark>> = BTreeMap::new();
    for m in marks {
        if before(m) != m.value && before(m) == m.base {
            groups.entry((&m.base, &m.value)).or_default().push(m);
        }
    }
    let at = crate::audit::now_iso8601();
    // 変えた跡を先に残す。残せなければ何も変えない
    let trail: Vec<(String, &str, String)> = (groups.iter())
        .flat_map(|((base, value), list)| list.iter().map(move |m| (*base, *value, *m)))
        .map(|(base, value, m)| {
            let meta = json!({
                "kind": PAYMENT_CHECK, "sub_id": "", "before": base, "after": value,
                "op": crate::audit::new_uuid(),
            });
            (
                crate::audit::new_uuid(),
                m.deal_id.as_str(),
                meta.to_string(),
            )
        })
        .collect();
    if trail.is_empty() {
        return Ok(saved);
    }
    let mut params: Vec<&dyn ToSqlTurso> = vec![&who.account_id, &who.session_id, &at];
    let mut values = Vec::new();
    for (id, deal, meta) in &trail {
        let n = params.len();
        params.extend([id as &dyn ToSqlTurso, deal, meta]);
        values.push(format!(
            "(?{}, ?1, ?2, ?3, 'flow_record', 'deal', ?{}, ?{})",
            n + 1,
            n + 2,
            n + 3
        ));
    }
    t.execute(
        &format!(
            "INSERT INTO activity_logs \
             (id, account_id, session_id, at, event_type, target_type, target_id, meta) VALUES {}",
            values.join(", ")
        ),
        &params,
    )?;
    let mut written: HashSet<String> = HashSet::new();
    for ((base, value), list) in &groups {
        let mut params: Vec<&dyn ToSqlTurso> = vec![value, &who.email, &at, base];
        params.extend(list.iter().map(|m| &m.deal_id as &dyn ToSqlTurso));
        let values: Vec<String> = (0..list.len())
            .map(|i| format!("(?{}, '{PAYMENT_CHECK}', '', ?1, ?2, ?3)", i + 5))
            .collect();
        // 読んでから書くまでの間に別の人が変えていたら書かない
        let r = t.query(
            &format!(
                "INSERT INTO flow_records (deal_id, kind, sub_id, value, by_email, at) VALUES {} \
                 ON CONFLICT(deal_id, kind, sub_id) DO UPDATE SET value = excluded.value, by_email = excluded.by_email, at = excluded.at \
                 WHERE flow_records.value = ?4 RETURNING deal_id",
                values.join(", ")
            ),
            &params,
        );
        match r {
            Ok(rows) => written.extend(rows.iter().map(|r| text(r, "deal_id"))),
            // 一部の組だけ書けたときは、書けた分を返す (画面は残りを知らせる)
            Err(e) if written.is_empty() => return Err(e),
            Err(e) => tracing::warn!("flow: 入金の印の一部を書けませんでした: {e}"),
        }
    }
    for (id, _, meta) in trail.iter().filter(|(_, d, _)| !written.contains(*d)) {
        let mut meta: Value = serde_json::from_str(meta).unwrap_or_default();
        meta[UNSAVED] = json!(true);
        // 印を付けられなくても、書けなかったことの知らせ方は変えない
        if let Err(e) = t.execute(
            "UPDATE activity_logs SET meta = ?1 WHERE id = ?2",
            &[&meta.to_string(), id],
        ) {
            tracing::warn!("flow: 書けなかった記録の跡に印を付けられませんでした: {e}");
        }
    }
    saved.extend(written);
    saved.sort();
    Ok(saved)
}

/// 入れた人
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub email: String,
    pub account_id: String,
    pub session_id: String,
}

impl Who {
    /// ログインの情報から。アカウントの番号が無ければメールで代わりにする
    pub async fn of(session: &tower_sessions::Session, email: &str) -> Self {
        let get = |k: &'static str| async move {
            session
                .get::<String>(k)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let account = get(crate::SESSION_ACCOUNT_ID_KEY).await;
        Who {
            email: email.to_string(),
            account_id: if account.is_empty() {
                email.to_string()
            } else {
                account
            },
            session_id: get(crate::SESSION_LOGIN_SESSION_ID_KEY).await,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// 入力の誤り (人に見せる文)
    Invalid(String),
    /// 見ていた値と今の値が違う (ほかの人が変えた)
    Conflict,
    Unavailable(String),
}

/// 掲載前の確認の記録 ([`PREPUBLISH_OK`]) がある取引と、記録のある求人 (取引 → 求人)。
/// `deals` (使う決まりで今読んだ取引) だけ。記録は消さないので、絞らないと終わった契約の求人まで毎周読む
pub fn listings_with_records<'a>(
    values: &'a [FlowRecordValue],
    deals: &HashSet<&str>,
) -> HashMap<&'a str, HashSet<&'a str>> {
    let mut out: HashMap<&str, HashSet<&str>> = HashMap::new();
    for v in values {
        if deals.contains(v.deal_id.as_str()) && v.kind == PREPUBLISH_OK {
            out.entry(v.deal_id.as_str())
                .or_default()
                .insert(v.sub_id.as_str());
        }
    }
    out
}

/// 記録を取引の値に混ぜる (`record:<種類>`)。前に混ぜた値は消してから入れる。
///
/// 前の契約で入れた記録は混ぜない ([`is_previous_contract`])。
/// 求人ごとの記録は、**対象の求人の全部に記録がある取引 (`complete`) だけ**に、一番新しい日を入れる
/// (求人 10 件のうち 1 件を確かめただけで、取引が次へ進まないように)
pub fn attach(records: &mut [FlowRecord], values: &[FlowRecordValue], complete: &HashSet<String>) {
    let mut by_deal: HashMap<&str, Vec<&FlowRecordValue>> = HashMap::new();
    for v in values {
        by_deal.entry(v.deal_id.as_str()).or_default().push(v);
    }
    for r in records {
        r.props.retain(|k, _| !is_record_property(k));
        mark_fixes(r, by_deal.get(r.id.as_str()).map_or(&[], Vec::as_slice));
        let from = ContractFrom::of(r);
        for v in by_deal.get(r.id.as_str()).into_iter().flatten() {
            if kind(&v.kind).is_some_and(|k| k.per_listing) && !complete.contains(&r.id) {
                continue;
            }
            if is_previous_contract(v, &from) {
                continue;
            }
            let slot = r.props.entry(format!("{PREFIX}{}", v.kind)).or_default();
            if v.value > *slot {
                *slot = v.value.clone();
            }
        }
    }
}

/// 確かめる求人のうち、「直しが要る」と入れてまだ確認が済んでいない件数を、取引に付ける (D318)
fn mark_fixes(r: &mut FlowRecord, own: &[&FlowRecordValue]) {
    use super::detect::{CHECK_LISTINGS, FIX_LISTINGS};
    r.props.remove(FIX_LISTINGS);
    let has = |kind: &str, id: &str| own.iter().any(|v| v.kind == kind && v.sub_id == id);
    let n = (r.prop(CHECK_LISTINGS).unwrap_or("").split(','))
        .filter(|id| !id.is_empty() && has(PREPUBLISH_FIX, id) && !has(PREPUBLISH_OK, id))
        .count();
    if n > 0 {
        r.props.insert(FIX_LISTINGS.into(), n.to_string());
    }
}

#[cfg(test)]
mod order_sent_tests {
    use super::*;

    #[test]
    fn 申込書を送った日は取引に1つの日付() {
        let k = validate("900", ORDER_SENT, "", "2026-12-11").expect("入る");
        assert!(!k.per_listing);
        assert!(is_record_property(&format!("{PREFIX}{ORDER_SENT}")));
        // 取り消し (空) も入る
        assert!(validate("900", ORDER_SENT, "", "").is_ok());
        assert!(matches!(
            validate("900", ORDER_SENT, "", "12/11"),
            Err(SaveError::Invalid(_))
        ));
        assert!(matches!(
            validate("900", ORDER_SENT, "77", "2026-12-11"),
            Err(SaveError::Invalid(_))
        ));
    }

    /// D171: 今の契約が始まる前に入れた記録だけを、前の契約のものとする
    #[test]
    fn 前の契約で入れた記録を見分ける() {
        let rec = |kind: &str, value: &str, at: &str| FlowRecordValue {
            deal_id: "900".into(),
            kind: kind.into(),
            sub_id: String::new(),
            value: value.into(),
            by: String::new(),
            at: at.into(),
        };
        let time = super::super::detect::parse_hubspot_time;
        let from = |stage: &str, entered: &str, closed: &str| ContractFrom {
            stage: stage.into(),
            entered: time(entered),
            closed: time(closed),
        };
        // 申込書: 送った後に成約・納品管理へ入ったかだけで見る (ヨミの行き来では消えない)
        let sent = rec(ORDER_SENT, "2026-05-01", "2026-05-01T01:00:00Z");
        let now = "2026-12-10T01:00:00Z";
        assert!(!is_previous_contract(&sent, &from("52035891", now, "")));
        let before = from("52035891", now, "2026-04-30T01:00:00Z");
        assert!(!is_previous_contract(&sent, &before));
        let after = from("52035891", now, "2026-05-07T01:00:00Z");
        assert!(is_previous_contract(&sent, &after));
        // 初回 MTG: 入れた日は古いが予定日は今の契約
        let day = rec(FIRST_MTG_AT, "2026-12-15T10:00", "2026-05-01T01:00:00Z");
        let mtg = from(BEFORE_FIRST_MTG, now, "2026-12-10T01:00:00Z");
        assert!(!is_previous_contract(&day, &mtg));
        let old = rec(FIRST_MTG_DATE, "2026-05-20", "2026-05-01T01:00:00Z");
        assert!(is_previous_contract(&old, &mtg));
        // 始まりのステージでない・入った時刻が分からないときは使う
        assert!(!is_previous_contract(&old, &from("52016154", now, "")));
        assert!(!is_previous_contract(&old, &from(BEFORE_FIRST_MTG, "", "")));
        // 契約ごとに入れ直さない記録は見分けない
        let ok = rec(MEETING_CONFIRMED, "2026-05-01", "2026-05-01T01:00:00Z");
        assert!(!is_previous_contract(&ok, &after));
    }
}
