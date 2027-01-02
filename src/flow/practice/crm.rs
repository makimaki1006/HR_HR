//! CRM の画面・「やること」の下書き・反映待ちの再送が、練習の取引を HubSpot に書かない・外へ送らないようにする所。
//!
//! - 保存 (取引と、取引に結び付いた応募): 受け付けた値は枠の記録に回し、画面では HubSpot から読んだ値の上に重ねて見せる
//! - メール: 門 ([`Gate::permits`]) が通さなければ、Gmail にも HubSpot にも出さない
//! - 名前に【練習】が付いているのに一覧に無いもの: スイッチが切でも断る ([`is_marked`])

use std::collections::BTreeMap;

use super::config::PracticeEnv;
use super::gate::{stage_label, Act, Gate, StageTo, Stopped};
use super::{store, MARK};
use crate::audit::AuditDb;
use crate::crm::pending::Step;
use crate::flow::actions::FlowActionState;
use crate::hubspot::{HubSpotClient, HubSpotRecord};

type Values = BTreeMap<String, Option<String>>;

const APPLICANT: &str = "0-421";

/// 名前に【練習】が付いているかを見る項目。保存の前に今の値を読むついでに読む
pub fn mark_properties(object: &str) -> &'static [&'static str] {
    match object {
        "deals" => &["dealname"],
        APPLICANT => &["ouboshashimei", "oubosaki_torihiki_name"],
        _ => &[],
    }
}

/// 名前に【練習】が付いているか
pub fn is_marked(object: &str, properties: &Values) -> bool {
    mark_properties(object).iter().any(|p| {
        let v = properties.get(*p).and_then(|v| v.as_deref());
        v.is_some_and(|v| v.contains(MARK))
    })
}

/// 断った理由 (画面に出す番号と文)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub code: &'static str,
    pub message: String,
}

impl Refused {
    /// 名前に【練習】があるのに一覧に無い
    pub fn unlisted() -> Self {
        Self {
            code: "practice_unlisted",
            message: format!("名前に{MARK}が付いています。練習の一覧に足してから、もう一度行ってください。何も変わっていません"),
        }
    }

    fn unreadable() -> Self {
        Self {
            code: "practice_unreadable",
            message: "練習の一覧を確かめられないため、止めました。少し待ってから、もう一度行ってください。何も変わっていません".into(),
        }
    }

    pub fn body(&self) -> serde_json::Value {
        serde_json::json!({"error": self.code, "error_kind": self.code, "message": self.message})
    }
}

impl From<Stopped> for Refused {
    fn from(s: Stopped) -> Self {
        Self {
            code: "practice_refused",
            message: s.0,
        }
    }
}

/// この取引・応募を受け持つ、一覧にある練習の取引。無ければ `None`。スイッチが切なら何も読まない。
/// 応募は、求人票 (0-420) を通して結び付いた取引で見る
pub async fn listed(
    env: &PracticeEnv,
    audit: &AuditDb,
    client: &HubSpotClient,
    id: &str,
    applicant: bool,
) -> Result<Option<String>, Refused> {
    if !env.on {
        return Ok(None);
    }
    let s = (store::load(audit).await).map_err(|_| Refused::unreadable())?;
    let has = |id: &str| s.deals.iter().any(|d| d.id == id);
    if !applicant {
        return Ok(has(id).then(|| id.to_string()));
    }
    if s.deals.is_empty() {
        return Ok(None);
    }
    let linked = async {
        let jobs = (client.batch_association_ids_strict(APPLICANT, "0-420", &[id.to_string()]))
            .await?
            .remove(id)
            .unwrap_or_default();
        if jobs.is_empty() {
            return Ok(Vec::new());
        }
        let deals = client
            .batch_association_ids_strict("0-420", "deals", &jobs)
            .await?;
        Ok::<_, crate::hubspot::HubSpotError>(deals.into_values().flatten().collect())
    };
    let deals: Vec<String> = linked.await.map_err(|_| Refused::unreadable())?;
    Ok(deals.into_iter().find(|d| has(d)))
}

/// 保存を、HubSpot へ送る代わりに枠の記録へ回し、変わった値を返す。動かせるのはオーナーだけ。
/// `deal_id` は [`listed`] が返した練習の取引、`id` は保存する取引か応募
pub async fn frame(
    state: &crate::AppState,
    env: &PracticeEnv,
    deal_id: &str,
    id: &str,
    operation_id: &str,
    steps: &[Step],
    by: &str,
) -> Result<Values, Stopped> {
    let (mut stage, mut values) = (None, Values::new());
    let applicant =
        (id != deal_id || steps.iter().any(|s| s.object == APPLICANT)).then(|| id.to_string());
    let object = if applicant.is_some() {
        APPLICANT
    } else {
        "deals"
    };
    let mut other = false;
    for s in steps {
        if s.object != object || s.id != id {
            other = true;
            continue;
        }
        values.extend(s.set.clone());
        if let Some(m) = &s.stage {
            stage = Some(StageTo {
                pipeline_id: m.pipeline_id.clone(),
                stage_id: m.stage_id.clone(),
                label: stage_label(&m.stage_id),
            });
        }
    }
    let mut out = values.clone();
    // 応募のステージは、項目の 1 つとして届く
    if let (Some(_), Some(Some(to))) = (&applicant, values.remove("hs_pipeline_stage")) {
        let pipeline = steps
            .iter()
            .find_map(|s| s.base.get("hs_pipeline").cloned());
        stage = Some(StageTo {
            pipeline_id: pipeline.flatten().unwrap_or_default(),
            label: stage_label(&to),
            stage_id: to,
        });
    }
    if let (None, Some(s)) = (&applicant, &stage) {
        out.insert("pipeline".into(), Some(s.pipeline_id.clone()));
        out.insert("dealstage".into(), Some(s.stage_id.clone()));
    }
    let act = Act::Frame {
        applicant,
        stage,
        values,
    };
    let gate = Gate::with_env(state, env.clone());
    let why = if !env.is_boss(by) {
        Some("練習の取引を動かせるのは、オーナーだけです")
    } else if other {
        Some("練習の取引では、担当者・会社の項目は変えられません")
    } else {
        None
    };
    if let Some(why) = why {
        if let Some(audit) = &state.audit {
            store::log_only(audit, store::REFUSED, deal_id, operation_id, &act, by, why).await;
        }
        return Err(why.into());
    }
    let r = gate.run(deal_id, operation_id, act, by).await?;
    match r.action.state {
        FlowActionState::Done => {
            if id == deal_id {
                super::handover::after_frame(state, env, deal_id);
            }
            Ok(out)
        }
        _ => Err(Stopped(r.action.result)),
    }
}

/// CRM の画面から送るメール。練習の取引なら門を通し、通らなければ断る (断った分は記録に残す)。
/// 返すのは、練習の取引だったか
pub async fn mail(
    env: &PracticeEnv,
    audit: &AuditDb,
    client: &HubSpotClient,
    deal_id: &str,
    operation_id: &str,
    act: &Act,
    by: &str,
) -> Result<bool, Refused> {
    if listed(env, audit, client, deal_id, false).await?.is_none() {
        return Ok(false);
    }
    if !env.is_boss(by) {
        let why = "練習の取引からメールを送れるのは、オーナーだけです";
        store::log_only(audit, store::REFUSED, deal_id, operation_id, act, by, why).await;
        return Err(Stopped::from(why).into());
    }
    Gate::reader(env.clone(), audit, client)
        .admit(deal_id, operation_id, act, by)
        .await?;
    Ok(true)
}

/// 送った結果を、練習の記録に残す
pub async fn mail_sent(
    audit: &AuditDb,
    deal_id: &str,
    operation_id: &str,
    act: &Act,
    by: &str,
    sent: bool,
) {
    let (mark, text) = if sent {
        (store::SENT, "CRM の画面からメールを送りました")
    } else {
        (
            store::REFUSED,
            "Gmail から送れたかを確かめられません。送信済みのメールを見てください",
        )
    };
    store::log_only(audit, mark, deal_id, operation_id, act, by, text).await;
}

/// もう送ったメールを HubSpot に記録してよいか。練習の取引 (名前に【練習】が付いただけのものも) で、
/// 門が通さなければ待たせる。名前を読めないときは、今までどおり進める
pub async fn mail_record_waits(
    env: &PracticeEnv,
    audit: &AuditDb,
    client: &HubSpotClient,
    deal_id: &str,
    act: &Act,
) -> bool {
    match listed(env, audit, client, deal_id, false).await {
        Err(_) => true,
        Ok(Some(_)) => {
            let gate = Gate::reader(env.clone(), audit, client);
            gate.permits(deal_id, act).await.is_err()
        }
        Ok(None) => (client
            .get_object("deals", deal_id, mark_properties("deals"))
            .await)
            .is_ok_and(|r| is_marked("deals", &r.properties)),
    }
}

/// 取引の画面で、枠の中の値を重ねる。読めなければ `Err` (HubSpot の値を今の値として見せない)
pub async fn overlay(
    env: &PracticeEnv,
    audit: Option<&AuditDb>,
    deal: &mut HubSpotRecord,
) -> Result<(), String> {
    if !env.on {
        return Ok(());
    }
    let s = store::load(audit.ok_or("監査 DB がありません")?).await?;
    if let Some(d) = s.deals.iter().find(|d| d.id == deal.id) {
        d.overlay(&mut deal.properties);
    }
    Ok(())
}

/// 応募の画面で、枠の中の値を重ねる (保存したことのある応募だけ)
pub async fn overlay_applicant(
    env: &PracticeEnv,
    audit: Option<&AuditDb>,
    applicant: &mut HubSpotRecord,
) -> Result<(), String> {
    if !env.on {
        return Ok(());
    }
    let s = store::load(audit.ok_or("監査 DB がありません")?).await?;
    for d in &s.deals {
        d.overlay_applicant(&applicant.id, &mut applicant.properties);
    }
    Ok(())
}
