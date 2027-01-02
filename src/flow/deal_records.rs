//! 案件 1 件の HR_HR 側の記録を、「やること」の行が消えた後でも開いて直す所の中身。
//!
//! - 今の値 ([`records`])、直した人と前の値 (`activity_logs` の `flow_record`)、作った初回 MTG の会議を並べる
//! - 記録の種類は [`records::kinds`] から並べるので、種類が増えればここにも出る
//! - 見せるのは担当と管理者だけ (`drafts::routes` が確かめてから呼ぶ)。HubSpot には書かない

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::actions::{self, FlowActionState, FlowActionStatus};
use super::drafts::split_meeting_id;
use super::records::{self, FlowRecordValue, CANCEL_APPROVAL, FIRST_MTG_AT};
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;
use crate::hubspot::HubSpotClient;

/// 初回 MTG の会議を作る部品 (`drafts/first_meeting.rs`)
const FIRST_MEETING: &str = "first_meeting";
/// 1 回に読む直した跡の数 (仮)
const HISTORY_MAX: usize = 200;

/// `GET /api/flow/records/{deal_id}` の応答。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDealRecords {
    pub deal_id: String,
    pub deal_name: String,
    pub hubspot_url: String,
    pub kinds: Vec<FlowRecordKind>,
    /// 今の値 (取り消したものは入らない)
    pub records: Vec<FlowRecordValue>,
    /// 直した跡 (新しい順。1 年で消える)
    pub history: Vec<FlowRecordChange>,
    /// 初回 MTG の会議 (この案件で作ったもの)
    pub meetings: Vec<FlowRecordMeeting>,
    /// 求人ごとの記録に出てくる求人の名前 (求人の ID → 名前。読めなければ入らない)
    pub listing_names: HashMap<String, String>,
    /// 読めなかったもの・食い違い (人に見せる文)
    pub problems: Vec<String>,
}

impl FlowDealRecords {
    /// `keep` の種類だけにする (担当ではないが、その記録だけは入れられる人に見せる分)
    pub fn only(self, keep: impl Fn(&str) -> bool) -> Self {
        Self {
            deal_id: self.deal_id,
            deal_name: self.deal_name,
            hubspot_url: self.hubspot_url,
            kinds: self.kinds.into_iter().filter(|k| keep(&k.kind)).collect(),
            records: (self.records.into_iter())
                .filter(|r| keep(&r.kind))
                .collect(),
            history: (self.history.into_iter())
                .filter(|c| keep(&c.kind))
                .collect(),
            ..Default::default()
        }
    }
}

/// 記録の種類 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowRecordKind {
    pub kind: String,
    pub label: String,
    pub input: FlowRecordInput,
    /// 求人ごとに 1 つ
    pub per_listing: bool,
}

/// 入力の形。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowRecordInput {
    Date,
    DateTime,
    /// 承認した人・日・理由
    Approval,
    /// キャンセルの相談 (理由・返金・申し出の日・希望)
    CancelRequest,
    /// 相談への答え (承認・見送り)
    CancelDecision,
    /// 理由の文
    Reason,
    /// 計上の取引の番号 (2 件以上は `,` でつなぐ)
    CancelBooking,
    /// 返金したか相殺したかと、その日
    CancelRefunded,
    /// 入金を確かめたか (計上の取引だけ。入れるのは入金の確かめの行から)
    Payment,
    /// 返ってきた申込書の値 (入れるのは申込書の確かめの行から)
    OrderForm,
}

/// 直した跡 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowRecordChange {
    pub kind: String,
    pub sub_id: String,
    /// 前の値 (無ければ空)
    pub before: String,
    /// 後の値 (取り消しなら空)
    pub after: String,
    pub by: String,
    pub at: String,
}

/// この案件で作った初回 MTG の会議 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowRecordMeeting {
    /// 会議の開始 (日本時間の `YYYY-MM-DDTHH:MM`)
    pub start: String,
    pub state: FlowActionState,
    /// 会議の URL など
    pub result: String,
    pub by: String,
    pub at: String,
    /// 今の「初回 MTG の日時」と同じ会議
    pub current: bool,
}

fn view_of(k: &records::RecordKind) -> FlowRecordKind {
    let (label, input) = match k.kind {
        FIRST_MTG_AT => ("初回 MTG の日時", FlowRecordInput::DateTime),
        records::FIRST_MTG_DATE => ("初回 MTG の予定日", FlowRecordInput::Date),
        records::MEETING_CONFIRMED => ("前日の確認をした商談の日", FlowRecordInput::Date),
        records::ORDER_SENT => ("申込書を送った日", FlowRecordInput::Date),
        records::ORDER_RETURNED => ("申込書が返った日", FlowRecordInput::Date),
        records::ORDER_FORM => ("返ってきた申込書の値", FlowRecordInput::OrderForm),
        records::PAYMENT_CHECK => ("入金の印", FlowRecordInput::Payment),
        records::PREPUBLISH_OK => ("掲載前の確認をした日", FlowRecordInput::Date),
        records::PREPUBLISH_FIX => ("求人の直しが要ると入れた日", FlowRecordInput::Date),
        CANCEL_APPROVAL => ("キャンセルの承認", FlowRecordInput::Approval),
        records::CANCEL_REQUEST => ("キャンセルの相談", FlowRecordInput::CancelRequest),
        records::CANCEL_OK_MANAGER => (
            "キャンセルの承認（CS マネージャー）",
            FlowRecordInput::CancelDecision,
        ),
        records::CANCEL_OK_HEAD => (
            "キャンセルの承認（事業部長。返金ありのとき）",
            FlowRecordInput::CancelDecision,
        ),
        records::CANCEL_DOC_SENT => ("解除合意書を送った日", FlowRecordInput::Date),
        records::CANCEL_DOC_RETURNED => ("解除合意書が返った日", FlowRecordInput::Date),
        records::CANCEL_DOC_SKIPPED => ("解除合意書は出さない", FlowRecordInput::Reason),
        records::CANCEL_BOOKING => ("この契約のキャンセルの計上", FlowRecordInput::CancelBooking),
        records::CANCEL_KEPT => (
            "納品管理を閉じない（続きの契約がある）",
            FlowRecordInput::Reason,
        ),
        records::CANCEL_REFUND_DUE => ("合意書に書いた返金日", FlowRecordInput::Date),
        records::CANCEL_REFUNDED => ("キャンセルの返金・相殺", FlowRecordInput::CancelRefunded),
        other => (other, FlowRecordInput::Date),
    };
    FlowRecordKind {
        kind: k.kind.into(),
        label: label.into(),
        input,
        per_listing: k.per_listing,
    }
}

/// 直した跡 (新しい順)。
///
/// 跡は書く前に残すので、書けなかった分も行がある。同時に直して書けなかった行は印
/// ([`records::UNSAVED`]) で外す。印の無い行のうち、今の値より新しい (まだ書いていない・DB の失敗で
/// 書けなかった) 行は、後の値が今の値と違うので外す
async fn history(
    audit: &AuditDb,
    deal_id: &str,
    now: &[FlowRecordValue],
) -> Result<Vec<FlowRecordChange>, String> {
    let deal = deal_id.to_string();
    let rows = blocking(audit, move |t| {
        t.query(
            &format!(
                "SELECT l.at AS at, l.meta AS meta, l.account_id AS account_id, a.email AS email \
                 FROM activity_logs l LEFT JOIN accounts a ON a.id = l.account_id \
                 WHERE l.event_type = 'flow_record' AND l.target_id = ?1 \
                 ORDER BY l.at DESC, l.rowid DESC LIMIT {HISTORY_MAX}"
            ),
            &[&deal],
        )
    })
    .await?;
    // 今の値まで届いた記録
    let mut reached: HashSet<(String, String)> = HashSet::new();
    let mut out = Vec::new();
    for r in rows {
        let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let Ok(meta) = serde_json::from_str::<Value>(&s("meta")) else {
            continue;
        };
        if meta[records::UNSAVED] == true {
            continue;
        }
        let m = |k: &str| meta[k].as_str().unwrap_or("").to_string();
        let c = FlowRecordChange {
            kind: m("kind"),
            sub_id: m("sub_id"),
            before: m("before"),
            after: m("after"),
            by: Some(s("email"))
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| s("account_id")),
            at: s("at"),
        };
        let key = (c.kind.clone(), c.sub_id.clone());
        let current = now
            .iter()
            .find(|r| r.kind == c.kind && r.sub_id == c.sub_id)
            .map_or("", |r| r.value.as_str());
        if reached.contains(&key) || current == c.after {
            reached.insert(key);
            out.push(c);
        }
    }
    Ok(out)
}

/// 作った会議と、残っている会議の注意。
///
/// 今の日時と違う会議で、開始がまだ来ていないものだけを「残っています」と言う
fn meetings(
    found: Vec<FlowActionStatus>,
    at: Option<&str>,
    now: DateTime<FixedOffset>,
) -> (Vec<FlowRecordMeeting>, Vec<String>) {
    let (mut out, mut notes) = (Vec::new(), Vec::new());
    for a in found {
        let Some((_, start)) = split_meeting_id(&a.draft_id) else {
            continue;
        };
        if a.state == FlowActionState::Failed {
            continue;
        }
        let current = at.and_then(records::date_time) == Some(start);
        if !current && start > now.naive_local() {
            let when = start.format("%Y-%m-%d %H:%M");
            notes.push(if a.state == FlowActionState::Done {
                format!("前の会議が残っています（{when}）。要らなければ Zoom で消してください")
            } else {
                format!("前の会議（{when}）ができているかもしれません。Zoom で確かめてください")
            });
        }
        out.push(FlowRecordMeeting {
            start: start.format("%Y-%m-%dT%H:%M").to_string(),
            state: a.state,
            result: a.result,
            by: a.by,
            at: a.at,
            current,
        });
    }
    notes.sort();
    notes.dedup();
    out.sort_by(|a, b| b.start.cmp(&a.start));
    (out, notes)
}

/// 案件 1 件の記録を集める。`Err` は今の値を読めなかったとき (「記録なし」と出さない)
pub async fn load(
    audit: &AuditDb,
    hs: Option<&HubSpotClient>,
    deal_id: &str,
    deal_name: String,
    now: DateTime<Utc>,
    previous: impl Fn(&FlowRecordValue) -> bool,
) -> Result<FlowDealRecords, String> {
    let (values, made) = tokio::join!(
        records::of_deal(audit, deal_id),
        actions::meetings_of(audit, deal_id, FIRST_MEETING, now),
    );
    let values = values?;
    let find = |kind: &str| {
        values
            .iter()
            .find(|r| r.kind == kind && r.sub_id.is_empty())
            .map(|r| r.value.as_str())
    };
    let mut problems = Vec::new();
    let at = find(FIRST_MTG_AT);
    // 前の契約で入れた予定日とは比べない (言われたとおり直すと、今の契約の案内を送った印になる。D171)
    let old = |kind: &str| values.iter().any(|r| r.kind == kind && previous(r));
    let same_contract = !old(FIRST_MTG_AT) && !old(records::FIRST_MTG_DATE);
    if let (Some(at), Some(day), true) = (at, find(records::FIRST_MTG_DATE), same_contract) {
        if !at.starts_with(day) {
            problems.push("初回 MTG の日時と予定日の日が違います。どちらかを直してください".into());
        }
    }
    // 相談を直した・承認をやり直した後に残っている前の答えと日付 (D286)
    for r in &values {
        if super::cancel::is_stale(&values, r) {
            let label = records::kind(&r.kind).map_or(String::new(), |k| view_of(k).label);
            problems.push(format!(
                "「{label}」は、その後にキャンセルの相談・承認・合意書の日が変わったので使っていません。要れば入れ直してください"
            ));
        }
    }
    let list = match made {
        Ok(found) => {
            let (list, notes) = meetings(found, at, now.with_timezone(&super::detect::jst()));
            problems.extend(notes);
            list
        }
        Err(_) => {
            problems
                .push("作った会議を読めませんでした。前の会議が残っていないとは限りません".into());
            vec![]
        }
    };
    let changes = history(audit, deal_id, &values).await.unwrap_or_else(|_| {
        problems.push("直した跡を読めませんでした".into());
        vec![]
    });
    let ids: BTreeSet<&str> = values
        .iter()
        .map(|r| r.sub_id.as_str())
        .chain(changes.iter().map(|c| c.sub_id.as_str()))
        .filter(|s| !s.is_empty())
        .collect();
    let ids: Vec<String> = ids.into_iter().map(String::from).collect();
    let mut listing_names = HashMap::new();
    if let (Some(hs), false) = (hs, ids.is_empty()) {
        for r in hs
            .batch_read("0-420", &ids, &["hs_name"])
            .await
            .unwrap_or_default()
        {
            if let Some(Some(name)) = r.properties.get("hs_name") {
                listing_names.insert(r.id.clone(), name.clone());
            }
        }
    }
    Ok(FlowDealRecords {
        deal_id: deal_id.into(),
        deal_name,
        hubspot_url: crate::hubspot::deep_link::record_url(
            &crate::hubspot::deep_link::hubspot_portal_id(),
            crate::hubspot::RecordType::Deal,
            deal_id,
        ),
        kinds: records::kinds().iter().map(view_of).collect(),
        records: values,
        history: changes,
        meetings: list,
        listing_names,
        problems,
    })
}
