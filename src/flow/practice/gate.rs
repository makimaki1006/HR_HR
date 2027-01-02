//! 門。外へ何かをする処理は、全部ここの [`Gate::run`] を通る。

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use super::config::PracticeEnv;
use super::create::NewDeal;
use super::{out, recording, store, MARK};
use crate::audit::AuditDb;
use crate::flow::actions::{self, ActionId, ActionKind, FlowActResponse, What};
use crate::flow::drafts::SendOutcome;
use crate::hubspot::HubSpotClient;

/// 取引の項目 1 つの書き換え
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub property: String,
    pub label: String,
    pub to: String,
    /// 画面と記録に出す文 (担当者の名前など)
    pub to_text: String,
}

/// 進める先のステージ
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageTo {
    pub pipeline_id: String,
    pub stage_id: String,
    pub label: String,
}

/// 動作。**門が確かめた中身がそのまま外へ出る** (送り先を別に渡す口は無い)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// 枠の中だけで、ステージを進め、項目の値を変えたとみなす。HubSpot には書かない
    Frame {
        /// 練習の取引に結び付いた応募 (0-421) の番号。取引そのものなら None
        applicant: Option<String>,
        stage: Option<StageTo>,
        values: BTreeMap<String, Option<String>>,
    },
    /// HubSpot の取引のステージを動かす。[`stage_route`] が許したステージだけ
    HubSpotStage(StageTo),
    /// HubSpot の取引の項目を書く。[`OWNER_FIELDS`] だけ
    HubSpotWrite(Vec<Change>),
    /// HubSpot に練習の取引を 1 件、新しく作る。ステージは種類で決まる ([`super::create::NewKind::stage`])
    NewDeal(NewDeal),
    /// Zoom の会議を作る
    Meeting {
        host: String,
        guests: Vec<String>,
        topic: String,
        starts_at: String,
    },
    /// カレンダーの予定を作り、ゲストを招待する
    Event {
        host: String,
        guests: Vec<String>,
        title: String,
        starts_at: String,
        body: String,
    },
    Mail {
        from: String,
        to: Vec<String>,
        cc: Vec<String>,
        bcc: Vec<String>,
        subject: String,
        body: String,
    },
    /// 練習の取引に、録画から作った商談メモを付ける
    Note {
        html: String,
        /// 商談の日時 (UTC)
        at: String,
    },
}

/// 取引を作る動作の名前 (結果を入れるときに、できた取引を一覧に足す)
pub(super) const KIND_NEW_DEAL: &str = "practice_new_deal";

/// 取引の担当にあたる項目。替える先は `FLOW_PRACTICE_OWNERS` の人だけ
const OWNER_FIELDS: &[&str] = &["hubspot_owner_id", "consultant"];

/// ステージの進め方
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageRoute {
    /// HubSpot へ書いてよい
    HubSpot,
    /// 枠の中だけで進める (HubSpot のワークフローが動き、社内へ知らせが出るため)
    FrameOnly,
}

/// HubSpot へ書いてよいステージ (パイプライン, ステージ)。ワークフローが社内へ知らせを出さないと確かめたものだけを、
/// 使う処理と一緒に足す。今は 1 つも無いので、全部を枠の中だけで進める
const HUBSPOT_STAGES: &[(&str, &str)] = &[];

pub fn stage_route(pipeline_id: &str, stage_id: &str) -> StageRoute {
    if HUBSPOT_STAGES.contains(&(pipeline_id, stage_id)) {
        StageRoute::HubSpot
    } else {
        StageRoute::FrameOnly
    }
}

/// ステージの名前 (表に無ければ番号のまま)
pub(super) fn stage_label(stage_id: &str) -> String {
    (crate::crm::stage_rules::rules().get(stage_id))
        .and_then(|r| r.label.clone())
        .unwrap_or_else(|| stage_id.into())
}

impl Act {
    /// 記録に残す動作の名前
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Frame { .. } => "practice_frame",
            Self::HubSpotStage(_) => "practice_hubspot_stage",
            Self::HubSpotWrite(_) => "practice_hubspot_write",
            Self::NewDeal(_) => KIND_NEW_DEAL,
            Self::Meeting { .. } => "practice_meeting",
            Self::Event { .. } => "practice_event",
            Self::Mail { .. } => "practice_mail",
            Self::Note { .. } => "practice_note",
        }
    }

    /// 画面に出す動作の名前
    pub fn kind_label(kind: &str) -> &'static str {
        match kind {
            "practice_frame" => "取引を進める（練習の枠の中だけ）",
            "practice_hubspot_stage" => "HubSpot のステージを動かす",
            "practice_hubspot_write" => "HubSpot の取引を書き換える",
            KIND_NEW_DEAL => "HubSpot に取引を作る",
            "practice_meeting" => "Zoom の会議を作る",
            "practice_event" => "カレンダーに招待する",
            "practice_mail" => "メールを送る",
            "practice_note" => "取引に商談メモを付ける",
            _ => "不明",
        }
    }

    /// この動作の持ち主・送り主と、届くアドレスの全部 (CC・BCC・ゲストも)
    fn addresses(&self) -> Option<(&str, Vec<&str>)> {
        let (host, to): (&str, Vec<&Vec<String>>) = match self {
            Self::Frame { .. }
            | Self::HubSpotStage(_)
            | Self::HubSpotWrite(_)
            | Self::Note { .. }
            | Self::NewDeal(_) => return None,
            Self::Meeting { host, guests, .. } | Self::Event { host, guests, .. } => {
                (host, vec![guests])
            }
            Self::Mail {
                from, to, cc, bcc, ..
            } => (from, vec![to, cc, bcc]),
        };
        Some((host, to.into_iter().flatten().map(String::as_str).collect()))
    }

    /// この動作で外へ出る文の全部。**動作を足したら、ここにも必ず足す** (元の顧客の言葉をここで探す)
    pub(super) fn texts(&self) -> Vec<&str> {
        fn stage(s: &StageTo) -> Vec<&str> {
            vec![&s.pipeline_id, &s.stage_id, &s.label]
        }
        let mut v: Vec<&str> = match self {
            Self::Frame {
                applicant,
                stage: to,
                values,
            } => {
                let each = values.iter().flat_map(|(k, v)| [Some(k), v.as_ref()]);
                let each = each.chain([applicant.as_ref()]);
                let to = to.iter().flat_map(stage);
                to.chain(each.flatten().map(String::as_str)).collect()
            }
            Self::HubSpotStage(s) => stage(s),
            Self::HubSpotWrite(v) => (v.iter())
                .flat_map(|c| [&c.property, &c.label, &c.to, &c.to_text])
                .map(String::as_str)
                .collect(),
            Self::Meeting {
                topic, starts_at, ..
            } => vec![topic, starts_at],
            Self::Event {
                title,
                starts_at,
                body,
                ..
            } => vec![title, starts_at, body],
            Self::Mail { subject, body, .. } => vec![subject, body],
            Self::Note { html, at } => vec![html, at],
            Self::NewDeal(d) => std::iter::once(&d.name)
                .chain(d.values.values())
                .map(String::as_str)
                .collect(),
        };
        if let Some((host, to)) = self.addresses() {
            v.push(host);
            v.extend(to);
        }
        v
    }

    /// 記録の「相手」
    pub(super) fn to_text(&self) -> String {
        let list = |v: &[String]| v.join("、");
        match self {
            Self::Frame {
                applicant: Some(id),
                ..
            } => format!("練習の枠（応募 {id}）"),
            Self::Frame { .. } => "練習の枠".into(),
            Self::HubSpotStage(_) | Self::HubSpotWrite(_) | Self::Note { .. } => {
                "HubSpot の取引".into()
            }
            Self::NewDeal(d) => format!("HubSpot の新しい取引（{}）", d.kind.label()),
            Self::Meeting { host, guests, .. } | Self::Event { host, guests, .. } => {
                if guests.is_empty() {
                    host.clone()
                } else {
                    format!("{host} / ゲスト {}", list(guests))
                }
            }
            Self::Mail { to, cc, bcc, .. } => {
                let mut s = list(to);
                for (name, v) in [("CC", cc), ("BCC", bcc)] {
                    if !v.is_empty() {
                        s.push_str(&format!(" / {name} {}", list(v)));
                    }
                }
                s
            }
        }
    }

    /// 記録の「内容」
    pub(super) fn summary(&self) -> String {
        match self {
            Self::HubSpotStage(s) => s.label.clone(),
            Self::Frame { stage, values, .. } => {
                let stage = stage.iter().map(|s| format!("ステージ: {}", s.label));
                let each = values
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v.as_deref().unwrap_or("（空）")));
                stage.chain(each).collect::<Vec<_>>().join("、")
            }
            Self::NewDeal(d) => d.summary(),
            Self::HubSpotWrite(v) => {
                let each = v.iter().map(|c| format!("{}: {}", c.label, c.to_text));
                each.collect::<Vec<_>>().join("、")
            }
            Self::Meeting {
                topic, starts_at, ..
            } => format!("{topic}（{starts_at}）"),
            Self::Event {
                title, starts_at, ..
            } => format!("{title}（{starts_at}）"),
            Self::Mail { subject, body, .. } => format!("{subject}\n{body}"),
            Self::Note { html, .. } => {
                let text = super::words::plain(&html.replace("</p>", "\n"));
                text.chars().take(300).collect()
            }
        }
    }

    /// 中身だけで分かる誤り
    fn check(&self) -> Result<(), &'static str> {
        let empty = |v: &[&str]| v.iter().any(|s| s.trim().is_empty());
        match self {
            Self::Frame { stage: Some(s), .. }
                if empty(&[&s.pipeline_id, &s.stage_id, &s.label]) =>
            {
                Err("進める先のステージが空です")
            }
            Self::Frame {
                stage: None,
                values,
                ..
            } if values.is_empty() => Err("変えるものがありません"),
            Self::HubSpotStage(s)
                if stage_route(&s.pipeline_id, &s.stage_id) != StageRoute::HubSpot =>
            {
                Err("HubSpot では動かさないステージです。練習の枠の中だけで進めてください")
            }
            Self::HubSpotWrite(v)
                if v.is_empty()
                    || v.iter()
                        .any(|c| !OWNER_FIELDS.contains(&c.property.as_str())) =>
            {
                Err("練習で書いてよい項目ではありません")
            }
            Self::NewDeal(d) => d.check(),
            Self::Event { guests, .. } if guests.is_empty() => Err("招待する相手が空です"),
            Self::Mail { to, .. } if to.is_empty() => Err("宛先が空です"),
            Self::Note { html, at } if empty(&[html, at]) => Err("メモの中身が空です"),
            _ => Ok(()),
        }
    }
}

/// 門を通った印。中身は門だけが作れ、[`out`] はこれが無いと呼べない
pub struct Pass {
    deal_id: String,
    act: Act,
    /// CRM の書き込みの台帳に渡す番号 (予約 1 回につき 1 つ)
    op: String,
}

impl Pass {
    pub fn deal_id(&self) -> &str {
        &self.deal_id
    }
    pub fn act(&self) -> &Act {
        &self.act
    }
    pub fn op(&self) -> &str {
        &self.op
    }
}

/// 外へ出した結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// できた。`made` はできた物の番号 (会議・予定・メール。無ければ空)
    Done { text: String, made: String },
    /// **確かに**何も起きていない
    Failed(String),
    /// 起きたかどうか分からない。やり直さない
    Unknown(String),
}

type Hands = Arc<dyn Fn(Pass) -> Pin<Box<dyn Future<Output = Out> + Send>> + Send + Sync>;

/// 実行しなかった理由 (そのまま画面に出す文)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped(pub String);

impl From<&str> for Stopped {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

#[derive(Clone)]
pub struct Gate {
    env: PracticeEnv,
    audit: Option<AuditDb>,
    hubspot: Option<Arc<HubSpotClient>>,
    hands: Hands,
}

impl Gate {
    pub fn of(state: &crate::AppState) -> Self {
        Self::with_env(state, PracticeEnv::from_env())
    }

    pub fn with_env(state: &crate::AppState, env: PracticeEnv) -> Self {
        let audit = state.audit.clone();
        let a = audit.clone();
        let hubspot = state.crm_hubspot();
        Self {
            env,
            hubspot: hubspot.clone(),
            audit,
            hands: Arc::new(move |pass| Box::pin(out::perform(pass, a.clone(), hubspot.clone()))),
        }
    }

    /// 通してよいかを見るだけの門 (外へ出す所を持たない)
    pub(super) fn reader(env: PracticeEnv, audit: &AuditDb, hubspot: &HubSpotClient) -> Self {
        Self {
            env,
            audit: Some(audit.clone()),
            hubspot: Some(Arc::new(hubspot.clone())),
            hands: Arc::new(|_| {
                Box::pin(async { Out::Failed("ここからは動かせません".into()) })
            }),
        }
    }

    #[cfg(test)]
    pub(super) fn for_test(
        env: PracticeEnv,
        audit: Option<AuditDb>,
        hubspot: Option<Arc<HubSpotClient>>,
        hands: Hands,
    ) -> Self {
        Self {
            env,
            audit,
            hubspot,
            hands,
        }
    }

    /// 取引を今読み、名前に【練習】が入っているかを確かめる。入っていれば (取引名, HubSpot のステージの番号) を返す
    pub async fn practice_deal(&self, deal_id: &str) -> Result<(String, String), Stopped> {
        if deal_id.is_empty() || !deal_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("取引の番号が数字ではありません".into());
        }
        let hs = self.hubspot.as_ref().ok_or("HubSpot の鍵がありません")?;
        let r = (hs
            .get_object_fresh("deals", deal_id, &["dealname", "dealstage"])
            .await)
            .map_err(|_| Stopped::from("HubSpot から取引を読めませんでした"))?;
        let get = |k: &str| r.properties.get(k).cloned().flatten().unwrap_or_default();
        let name = get("dealname");
        // まとめられた取引は、別の番号で返る
        if r.id != deal_id || r.archived {
            return Err("取引がまとめられたか、消されています".into());
        }
        if !name.contains(MARK) {
            return Err(Stopped(format!("取引名に{MARK}が入っていません")));
        }
        Ok((name, get("dealstage")))
    }

    /// 新しい取引に結び付けるものが、全部練習のために作った物か (今 HubSpot から読んで確かめる)。
    /// 本物の会社に結び付けると、HubSpot のワークフローがその会社の項目を書き換える
    async fn links_are_practice(&self, d: &NewDeal) -> Result<(), Stopped> {
        let hs = self.hubspot.as_ref().ok_or("HubSpot の鍵がありません")?;
        for id in &d.companies {
            let r = (hs.get_object_fresh("companies", id, &["name"]).await)
                .map_err(|_| Stopped::from("会社を読めませんでした"))?;
            let name = r.properties.get("name").cloned().flatten();
            if r.id != *id || r.archived || !name.is_some_and(|n| n.contains(MARK)) {
                return Err(Stopped(format!(
                    "結び付いた会社の名前に{MARK}が入っていません"
                )));
            }
        }
        for id in &d.contacts {
            let r = (hs.get_object_fresh("contacts", id, &["email"]).await)
                .map_err(|_| Stopped::from("担当者を読めませんでした"))?;
            let email = r.properties.get("email").cloned().flatten();
            let ok = |e: String| (self.env.addresses.as_ref()).is_some_and(|a| a.contains(&e));
            if r.id != *id || r.archived || !email.is_some_and(ok) {
                return Err("結び付いた担当者のアドレスが、許した送り先ではありません".into());
            }
        }
        Ok(())
    }

    /// スイッチ・止めるボタン・練習の一覧
    async fn open_for(&self, deal_id: &str) -> Result<&AuditDb, Stopped> {
        if !self.env.on {
            return Err("練習のスイッチが切れています".into());
        }
        let audit = (self.audit.as_ref()).ok_or("記録を残せないため、動かせません")?;
        let s = (store::load(audit).await)
            .map_err(|_| Stopped::from("練習の一覧を読めませんでした"))?;
        if s.stopped {
            return Err("練習を止めています".into());
        }
        if !s.deals.iter().any(|d| d.id == deal_id) {
            return Err("練習の一覧に無い取引です".into());
        }
        Ok(audit)
    }

    /// 6 つの確かめ。1 つでも外れれば理由を返す
    async fn check(&self, deal_id: &str, act: &Act) -> Result<&AuditDb, Stopped> {
        act.check()?;
        let (Some(addresses), Some(hosts), Some(owners)) =
            (&self.env.addresses, &self.env.hosts, &self.env.owners)
        else {
            return Err(
                "送ってよいアドレスか、持ち主・送り主か、替えてよい担当の設定が足りません".into(),
            );
        };
        if let Some((host, to)) = act.addresses() {
            if !hosts.contains(host) {
                return Err("許していない持ち主・送り主です".into());
            }
            if to.iter().any(|a| !addresses.contains(*a)) {
                return Err("許していない送り先が入っています".into());
            }
        }
        if let Act::HubSpotWrite(v) = act {
            if v.iter().any(|c| !owners.contains(&c.to)) {
                return Err("許していない担当に替えようとしています".into());
            }
        }
        if let Act::NewDeal(d) = act {
            if d.owners().any(|o| !owners.contains(o)) {
                return Err("許していない担当が入っています".into());
            }
        }
        let audit = self.open_for(deal_id).await?;
        recording::stop_if_borrowed(audit, deal_id, act).await?;
        self.practice_deal(deal_id).await?;
        if let Act::NewDeal(d) = act {
            if !d.deals.iter().any(|id| id == deal_id) {
                return Err("元の取引と結び付いていません".into());
            }
            for id in d.deals.iter().filter(|id| *id != deal_id) {
                self.open_for(id).await?;
                self.practice_deal(id).await?;
            }
            self.links_are_practice(d).await?;
            // 作った後に一覧へ足せないと、枠の外の取引になる
            let n = store::load(audit)
                .await
                .map_err(|_| "練習の一覧を読めませんでした")?;
            if n.deals.len() >= store::MAX_DEALS {
                return Err(
                    "練習の取引がいっぱいです。使わない取引を一覧から外してください".into(),
                );
            }
        }
        Ok(audit)
    }

    /// 門が今この動作を通すか。記録は残さない
    pub async fn permits(&self, deal_id: &str, act: &Act) -> Result<(), Stopped> {
        self.check(deal_id, act).await.map(|_| ())
    }

    /// [`Self::permits`] と同じ。断ったときは、理由つきで記録に残す
    /// (スイッチが切のときは残さない。監査 DB が無い・書けないときは残せない)
    pub async fn admit(
        &self,
        deal_id: &str,
        name: &str,
        act: &Act,
        by: &str,
    ) -> Result<(), Stopped> {
        let r = self.permits(deal_id, act).await;
        if let (Err(Stopped(why)), Some(audit), true) = (&r, &self.audit, self.env.on) {
            store::log_only(audit, store::REFUSED, deal_id, name, act, by, why).await;
        }
        r
    }

    /// 門を通し、一度だけ動かす。`name` は同じ取引・同じ動作の中での名前 (会議なら `名前@日時`)。
    /// 前に動かしていれば、その結果を返す。`Err` は何もしていないとき (断った理由は記録に残す)
    pub async fn run(
        &self,
        deal_id: &str,
        name: &str,
        act: Act,
        by: &str,
    ) -> Result<FlowActResponse, Stopped> {
        self.admit(deal_id, name, &act, by).await?;
        let audit = (self.audit.clone()).ok_or("記録を残せないため、動かせません")?;
        let id = action_id(deal_id, act.kind(), name);
        let what = What {
            kind: match act {
                // 結果は CRM の書き込みの台帳で決まる
                Act::HubSpotStage(_) | Act::HubSpotWrite(_) => ActionKind::Write,
                _ => ActionKind::Send,
            },
            choice: None,
        };
        let (me, a, i, deal, who) = (
            self.clone(),
            audit.clone(),
            id.clone(),
            deal_id.to_string(),
            by.to_string(),
        );
        actions::once_with_op(&audit, &id, by, what, move |op| async move {
            if (store::log_start(&a, &op, &i, &deal, &act, &who).await).is_err() {
                return SendOutcome::Failed("記録を残せなかったので、動かしていません".into());
            }
            // 確かめてから予約するまでの間に、止められていないか・言葉が足されていないかを、動かす直前にもう一度見る
            let open = match me.open_for(&deal).await {
                Ok(a) => recording::stop_if_borrowed(a, &deal, &act).await,
                Err(e) => Err(e),
            };
            let out = match open {
                Ok(()) => {
                    let pass = Pass {
                        deal_id: deal,
                        act,
                        op: op.clone(),
                    };
                    (me.hands)(pass).await
                }
                Err(Stopped(m)) => Out::Failed(m),
            };
            let (outcome, text, made) = match out {
                Out::Done { text, made } => {
                    let all = if made.is_empty() {
                        text.clone()
                    } else {
                        format!("{text}（番号 {made}）")
                    };
                    (SendOutcome::Done(all), text, made)
                }
                Out::Failed(m) => (SendOutcome::Failed(m.clone()), m, String::new()),
                Out::Unknown(m) => (SendOutcome::Unknown(m.clone()), m, String::new()),
            };
            store::log_end(&a, &op, &text, &made).await;
            outcome
        })
        .await
        .map_err(|_| Stopped::from("記録を残せなかったので、動かしていません"))
    }
}

/// 二重に動かさないための名前。真ん中は取引の番号 (`actions` が会議の鍵に使う)
pub(super) fn action_id(deal_id: &str, kind: &str, name: &str) -> ActionId {
    ActionId::new(&format!("practice:{deal_id}:0"), kind, name)
}
