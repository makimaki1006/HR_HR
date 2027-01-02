//! 練習の取引だけの「やること」。本物の見張り役と同じ決まりを、別の状態 ([`FlowState::for_practice`]) で回す。
//!
//! - HubSpot は、練習の取引だけを、枠の中の値 (ステージ・入った時刻・変えた項目) を重ねて見せる
//!   ([`crate::hubspot::lens::DealLens`])。取引の検索は HubSpot に送らず、番号で読んだ値に条件を当てる
//! - 周回の時計では回さない。オーナーが画面を開いたときに、枠が変わったか、前から [`KEEP`] を過ぎていれば回す
//! - 結果を見せるのはオーナーの画面だけ
//! - 本物の見張り役には、練習の取引を無いものとして見せる ([`real_only`])。一覧・件数・朝の知らせに入らない
//! - 何も送らず、HubSpot にも書かない (見え方を付けた複製は書き込みを断る)

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use ts_rs::TS;

use super::config::PracticeEnv;
use super::store::{self, PracticeState};
use super::MARK;
use crate::audit::AuditDb;
use crate::flow::detect::{jst, parse_hubspot_time, BusinessCalendar};
use crate::flow::worker::FlowState;
use crate::hubspot::lens::{DealLens, LensDeal};
use crate::hubspot::HubSpotClient;

/// 枠が変わっていなければ、この間は前の一覧を出す (仮)
const KEEP: Duration = Duration::from_secs(60);

/// 前に回したときの様子
struct Last {
    frame: Frame,
    clock: Option<NaiveDate>,
    at: Instant,
    /// そのとき使った項目。次はまとめて 1 回で読む
    used: BTreeSet<String>,
}

/// 取引の番号 → 枠の中の値
type Frame = BTreeMap<String, BTreeMap<String, Option<String>>>;

pub struct PracticeFlow {
    flow: Arc<FlowState>,
    last: Mutex<Option<Last>>,
}

impl Default for PracticeFlow {
    fn default() -> Self {
        Self {
            flow: Arc::new(FlowState::for_practice()),
            last: Mutex::new(None),
        }
    }
}

impl PracticeFlow {
    pub fn global() -> Arc<PracticeFlow> {
        static ONE: OnceLock<Arc<PracticeFlow>> = OnceLock::new();
        ONE.get_or_init(Arc::default).clone()
    }

    pub fn flow(&self) -> &Arc<FlowState> {
        &self.flow
    }

    /// 一覧を今の枠に合わせる。`force` なら前の一覧が新しくても回す (「済み」を押した・戻したとき)
    pub async fn refresh(
        &self,
        client: &HubSpotClient,
        audit: &AuditDb,
        s: &PracticeState,
        domains: &[String],
        force: bool,
    ) {
        // 同時に開かれても、回すのは 1 本
        let mut last = self.last.lock().await;
        let frame: Frame = (s.deals.iter())
            .map(|d| (d.id.clone(), d.values.clone()))
            .collect();
        if !force
            && (last.as_ref())
                .is_some_and(|l| l.frame == frame && l.clock == s.clock && l.at.elapsed() < KEEP)
        {
            return;
        }
        let before = last.take();
        // 日付を戻すと、先の日に読んだ定義がいつまでも古くならないので、日付が変わったら読み直す
        let same_day = before.as_ref().is_some_and(|l| l.clock == s.clock);
        let used = before.map(|l| l.used).unwrap_or_default();
        let shown = (frame.iter())
            .map(|(id, over)| LensDeal {
                id: id.clone(),
                over: over.clone(),
            })
            .collect();
        let lens = Arc::new(DealLens::new(shown, MARK, used));
        let client = client.with_lens(lens.clone());
        let now = store::now_at(s.clock);
        let portal = crate::hubspot::deep_link::hubspot_portal_id();
        self.flow.start_over(same_day).await;
        self.flow.set_domains(domains);
        // MTG の記録は、本物の見張り役が読んだものを見る (練習の取引の分が無ければ、無いまま)
        let held = FlowState::global().mtg_dates();
        self.flow.set_mtg_dates(held.map(|d| (*d).clone()));
        self.flow
            .run_cycle(&client, Some(audit), now, &portal)
            .await;
        // 担当ごとの件数・再架電日は周回の後で数え、次の周回で行になる
        self.flow.count_owners(&client, now).await;
        self.flow
            .run_cycle(&client, Some(audit), now, &portal)
            .await;
        *last = Some(Last {
            frame,
            clock: s.clock,
            at: Instant::now(),
            used: lens.used().await,
        });
    }
}

/// 「次へ進める」の行き先 1 つ
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
pub struct FlowPracticeStep {
    /// YYYY-MM-DD
    pub date: String,
    /// 例「満了の 60 日前」
    pub label: String,
    /// 取引名
    pub deal: String,
}

const MEETING: &str = "scheduled_business_meeting_date";
const STARTS: &str = "contract_start_date";
const ENDS: &str = "contract_expiration_date";
const ENTERED: &str = "hs_v2_date_entered_current_stage";

/// 練習の取引の日付から、次に行が出る日を近い順に並べる (今の練習の日付より後だけ)。
/// 日数は決まりの表の行 (前日の確認・定期 MTG・満了の前・失注や解約の後) に合わせる
fn steps_of(
    deal: &str,
    date: impl Fn(&str) -> Option<NaiveDate>,
    cal: &BusinessCalendar,
) -> Vec<FlowPracticeStep> {
    let mut out = Vec::new();
    let mut add = |label: &str, d: Option<NaiveDate>| {
        out.extend(d.map(|d| FlowPracticeStep {
            date: d.to_string(),
            label: label.into(),
            deal: deal.into(),
        }));
    };
    let later = |d: NaiveDate, n: u64| d.checked_add_days(Days::new(n));
    let sooner = |d: NaiveDate, n: u64| d.checked_sub_days(Days::new(n));
    if let Some(d) = date(MEETING) {
        add("商談の前営業日", Some(cal.sub(d, 1)));
        add("商談の日", Some(d));
        add("商談の翌営業日", Some(cal.add(d, 1)));
    }
    if let Some(d) = date(STARTS) {
        add("契約開始日", Some(d));
        add("契約開始の 31 日後", later(d, 31));
    }
    if let Some(d) = date(ENDS) {
        add("満了の 90 日前", sooner(d, 90));
        add("満了の 60 日前", sooner(d, 60));
        add("満了の 10 営業日前", Some(cal.sub(d, 10)));
        add("満了日", Some(d));
        add("満了の翌日", later(d, 1));
    }
    if let Some(d) = date(ENTERED) {
        add("今のステージに入った翌営業日", Some(cal.add(d, 1)));
        add("今のステージに入って 31 日後", later(d, 31));
        add("今のステージに入って 90 日後", later(d, 90));
    }
    out
}

impl PracticeFlow {
    /// 「次へ進める」の行き先。読めなければ `Err`
    pub async fn steps(
        &self,
        client: &HubSpotClient,
        audit: &AuditDb,
        s: &PracticeState,
    ) -> Result<Vec<FlowPracticeStep>, String> {
        if s.deals.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<String> = s.deals.iter().map(|d| d.id.clone()).collect();
        let names = ["dealname", MEETING, STARTS, ENDS, ENTERED];
        let rows = (client.batch_read("deals", &ids, &names).await)
            .map_err(|_| "取引の日付を読めないため、進める先を出せません".to_string())?;
        let cal = self.flow.calendar(Some(audit)).await;
        let today = store::now_at(s.clock).date_naive().to_string();
        let mut out = Vec::new();
        for mut r in rows {
            if let Some(d) = s.deals.iter().find(|d| d.id == r.id) {
                d.overlay(&mut r.properties);
            }
            let text = |k: &str| {
                (r.properties.get(k))
                    .and_then(|v| v.as_deref())
                    .unwrap_or("")
            };
            if !text("dealname").contains(MARK) {
                continue;
            }
            let date =
                |k: &str| parse_hubspot_time(text(k)).map(|t| t.with_timezone(&jst()).date_naive());
            out.extend(steps_of(text("dealname"), date, &cal));
        }
        out.retain(|x| x.date > today);
        out.sort();
        out.dedup();
        Ok(out)
    }
}

/// 本物の見張り役に見せるクライアント。練習の一覧の取引を、無いものとして扱う。
/// 一覧を読めなければ、前に読めた一覧を使う。名前に【練習】のある取引は、一覧に足す前・外した後・
/// 一覧をまだ読めていないとき・スイッチが切のときも除く (名前は今ある読み取りの答えで見るので、読む回数は増えない)
pub(crate) async fn real_only(client: &HubSpotClient, audit: Option<&AuditDb>) -> HubSpotClient {
    static LAST: OnceLock<Held> = OnceLock::new();
    real_only_with(
        &PracticeEnv::from_env(),
        client,
        audit,
        LAST.get_or_init(Mutex::default),
    )
    .await
}

/// 前に使った見え方 (一覧を読めないときに使い、次に読む項目もここから決める)
type Held = Mutex<Option<Arc<DealLens>>>;

pub(crate) async fn real_only_with(
    env: &PracticeEnv,
    client: &HubSpotClient,
    audit: Option<&AuditDb>,
    held: &Held,
) -> HubSpotClient {
    let by_name = || Arc::new(DealLens::hiding(&[], MARK, BTreeSet::new()));
    if !env.on {
        return client.with_lens(by_name());
    }
    let mut last = held.lock().await;
    let now = match audit {
        Some(a) => store::load(a).await.ok(),
        None => None,
    };
    if let Some(s) = now {
        let ids: Vec<String> = s.deals.into_iter().map(|d| d.id).collect();
        let used = match last.take() {
            Some(l) => l.used().await,
            None => BTreeSet::new(),
        };
        *last = (!ids.is_empty()).then(|| Arc::new(DealLens::hiding(&ids, MARK, used)));
    }
    client.with_lens(last.clone().unwrap_or_else(by_name))
}
