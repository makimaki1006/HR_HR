//! HubSpot に項目を作らず HR_HR 側に持つ記録 (監査 Turso の `flow_records`)。
//!
//! 決まりの表では、項目名のかわりに `record:first_mtg_date` のように書く。日付の元
//! (`"date": {"from": "property", "property": "record:first_mtg_date"}`) にも、条件 (`empty` / `not_empty` など) にも使える。
//! 周回が記録を取引の値に混ぜる ([`attach`]) ので、判定の側は HubSpot の項目と同じに扱う。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use super::detect::FlowRecord;
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;

/// 決まりの表で記録を指すときの頭
pub const PREFIX: &str = "record:";
/// 初回 MTG の予定日 (取引に 1 つ、`YYYY-MM-DD`)
pub const FIRST_MTG_DATE: &str = "first_mtg_date";
/// 掲載前の確認をした日 (取引 + 求人ごと、`YYYY-MM-DD`)
pub const PREPUBLISH_OK: &str = "prepublish_ok";
/// 申込書を送った日 (取引に 1 つ、`YYYY-MM-DD`)。送り直したら上書きする。J10c (返事の確かめ) の日の元
pub const ORDER_SENT: &str = "order_sent";

/// 初回 MTG の開始日時 (取引に 1 つ、日本時間の `YYYY-MM-DDTHH:MM`)。会議と案内の文を作るもと。
/// [`FIRST_MTG_DATE`] を入れると案内の「やること」が消えるので、日時だけを先に持てるように分けてある (D100)
pub const FIRST_MTG_AT: &str = "first_mtg_at";
/// キャンセルの承認 (取引に 1 つ、[`CancelApproval`] の JSON。D102)。入れた人と時刻は記録の `by` / `at`
pub const CANCEL_APPROVAL: &str = "cancel_approval";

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

/// 記録が前の契約のものになる時点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Renews {
    /// このステージに入ったとき。少し前 ([`SAME_CONTRACT_DAYS`]) に入れた記録は今の契約のもの
    AtStage(&'static str),
    /// 記録の後に成約か納品管理へ入ったとき。ヨミの行き来では変わらない (D182)
    AtClose,
}

/// リクロジ_納品管理の運用MTG実施前
const BEFORE_FIRST_MTG: &str = "52016153";
/// ステージに入る少し前に入れた記録は、今の契約のものとみなす (仮)
const SAME_CONTRACT_DAYS: i64 = 14;

const DATE_MESSAGE: &str = "日付は YYYY-MM-DD で入れてください";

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
            let today = chrono::Utc::now().with_timezone(&super::detect::jst());
            CancelApproval::parse(s)
                .is_some_and(|a| a.approved_on <= today.format("%Y-%m-%d").to_string())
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
/// - 申込書を送った日: 記録の後に、取引が成約か納品管理へ入ったことがあれば、前の契約のもの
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
        let before = t
            .query(
                "SELECT value FROM flow_records WHERE deal_id = ?1 AND kind = ?2 AND sub_id = ?3",
                &[&deal, &kind, &sub],
            )?
            .first()
            .and_then(|r| r.get("value").and_then(Value::as_str).map(String::from))
            .unwrap_or_default();
        if before == value {
            return Ok(true);
        }
        if base.is_some_and(|b| b != before) {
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

/// 求人ごとの記録がある取引と、記録のある求人 (取引 → 求人)。
/// `deals` (使う決まりで今読んだ取引) だけ。記録は消さないので、絞らないと終わった契約の求人まで毎周読む
pub fn listings_with_records<'a>(
    values: &'a [FlowRecordValue],
    deals: &HashSet<&str>,
) -> HashMap<&'a str, HashSet<&'a str>> {
    let mut out: HashMap<&str, HashSet<&str>> = HashMap::new();
    for v in values {
        if deals.contains(v.deal_id.as_str()) && kind(&v.kind).is_some_and(|k| k.per_listing) {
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
