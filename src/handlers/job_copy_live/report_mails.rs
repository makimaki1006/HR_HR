//! 応募の報告に当たるメールの読み取り（読み取りだけ）。突き合わせの決まりは `report_match`。
//!
//! HubSpot に残った送信メールを直接読む。初回は 1 日ずつさかのぼって `WINDOW_DAYS` 日分、
//! 以降は画面が開かれている間だけ `REFRESH` おきに、増えた分だけを `Background` の優先度で読む。
//! プロセス内にだけ持つ（単一インスタンス前提）。本文と HubSpot の応募者の氏名は突き合わせにだけ使い、
//! 応答にもログにも出さない（件名はそのまま返すので、件名に書かれた名前は見える）。
use super::report_match::{content, Applicant, Content, Kind};
use super::*;
use crate::hubspot::{HubSpotClient, HubSpotError};
use chrono::{DateTime, Duration as Days, FixedOffset, NaiveDate, Utc};
use std::collections::HashMap;
use std::time::Instant;

/// 「最後の報告」を探す日数。
const WINDOW_DAYS: i64 = 30;
/// 画面の一覧を出すのに要る日数（応募の 7 日 + 1）。
const SCREEN_DAYS: i64 = 8;
/// 本文を持つ日数。流れの見張り役が、連休をはさむと 14 日前の応募まで見る（`WATCH_DAYS` + 1）。
const TEXT_DAYS: i64 = 15;
const REFRESH: Duration = Duration::from_secs(5 * 60);
const RETRY: Duration = Duration::from_secs(60);
/// 最後に読めてからこの時間を過ぎたら、読み直しが終わるまで、いまの記録とは言わない。
const STALE_MINUTES: i64 = 15;
/// 検索への反映の遅れと、取引への関連付けの遅れの分を重ねて読む。
const OVERLAP_MINUTES: i64 = 30;
pub(super) struct Mail {
    pub(super) id: String,
    pub(super) at: DateTime<FixedOffset>,
    pub(super) subject: String,
    pub(super) content: Content,
    deals: Vec<String>,
    /// 社外の宛先。
    to: Vec<String>,
}
#[derive(Default)]
pub(super) struct Store {
    mails: HashMap<String, Mail>,
    /// 送信メールが 1 通でも HubSpot に残っている担当者 → 最後に見た時刻。
    senders: HashMap<String, DateTime<FixedOffset>>,
    applicants: HashMap<String, Applicant>,
    /// この日以降のメールを読み終えた。
    from: Option<NaiveDate>,
    read_at: Option<DateTime<Utc>>,
}
#[derive(Default)]
struct Inner {
    store: Store,
    refreshing: bool,
    tried: Option<Instant>,
    failed: bool,
}
#[derive(Default)]
pub(super) struct Cache(std::sync::Mutex<Inner>);

fn jst(at: DateTime<Utc>) -> DateTime<FixedOffset> {
    at.with_timezone(&FixedOffset::east_opt(9 * 3600).expect("JST"))
}
fn midnight(day: NaiveDate) -> DateTime<FixedOffset> {
    jst((day.and_hms_opt(0, 0, 0).expect("midnight") - Days::hours(9)).and_utc())
}
fn time(value: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|t| jst(t.with_timezone(&Utc)))
}
fn text<'a>(props: &'a Value, key: &str) -> &'a str {
    props[key].as_str().unwrap_or("")
}

/// 1 通の中身を、突き合わせに要る形だけにする。対象外（社内だけ・送れなかった・応募と関係ない）は None。
fn mail(id: &str, props: &Value, internal: &[String]) -> Option<Mail> {
    if !matches!(text(props, "hs_email_status"), "" | "SENT") {
        return None;
    }
    let to: Vec<String> = [
        text(props, "hs_email_to_email"),
        text(props, "hs_email_cc_email"),
    ]
    .join(";")
    .to_lowercase()
    .split([';', ',', ' '])
    .map(|a| a.trim_matches(['<', '>', '"']).to_owned())
    .filter(|a| {
        a.split_once('@')
            .is_some_and(|(_, host)| !internal.iter().any(|d| d == host))
    })
    .collect();
    if to.is_empty() {
        return None;
    }
    let subject = text(props, "hs_email_subject").trim();
    Some(Mail {
        id: id.to_owned(),
        at: time(text(props, "hs_timestamp"))?,
        content: content(subject, text(props, "hs_email_text"))?,
        deals: vec![],
        to,
        subject: subject.to_owned(),
    })
}

#[derive(Default)]
struct Page {
    mails: Vec<Mail>,
    /// 読んだが、対象でなかったメール（送れなかったと分かったものを、手元からも消す）。
    dropped: Vec<String>,
    senders: HashMap<String, DateTime<FixedOffset>>,
}
/// 送信メールのうち、`property`（HubSpot に残った時刻か、最後に変わった時刻）が `from` 以降・`to` より前のもの。
async fn read_mails(
    hs: &HubSpotClient,
    property: &str,
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
    internal: &[String],
) -> Result<Page, HubSpotError> {
    let mut out = Page::default();
    let mut after: Option<String> = None;
    loop {
        let mut body = json!({
            "filterGroups": [{"filters": [
                {"propertyName": "hs_email_direction", "operator": "EQ", "value": "EMAIL"},
                {"propertyName": property, "operator": "GTE", "value": from.timestamp_millis().to_string()},
                {"propertyName": property, "operator": "LT", "value": to.timestamp_millis().to_string()},
            ]}],
            "sorts": [{"propertyName": property, "direction": "ASCENDING"}],
            "properties": ["hs_timestamp", "hs_email_subject", "hs_email_text", "hs_email_to_email",
                "hs_email_cc_email", "hs_email_status", "hubspot_owner_id"],
            "limit": 200,
        });
        if let Some(after) = &after {
            body["after"] = json!(after);
        }
        let page = hs.search("emails", body).await?;
        for row in page["results"].as_array().into_iter().flatten() {
            let (Some(id), props) = (row["id"].as_str(), &row["properties"]) else {
                continue;
            };
            let owner = text(props, "hubspot_owner_id");
            if let Some(at) = time(text(props, "hs_timestamp")).filter(|_| !owner.is_empty()) {
                let last = out.senders.entry(owner.to_owned()).or_insert(at);
                *last = at.max(*last);
            }
            match mail(id, props, internal) {
                Some(m) => out.mails.push(m),
                None => out.dropped.push(id.to_owned()),
            }
        }
        after = page["paging"]["next"]["after"].as_str().map(str::to_owned);
        if after.is_none() {
            break;
        }
    }
    let ids: Vec<String> = out.mails.iter().map(|m| m.id.clone()).collect();
    if !ids.is_empty() {
        let mut deals = hs.batch_association_ids("emails", "deals", &ids).await?;
        for m in &mut out.mails {
            m.deals = deals.remove(&m.id).unwrap_or_default();
        }
    }
    Ok(out)
}
async fn read_applicants(
    hs: &HubSpotClient,
    ids: &[String],
) -> Result<HashMap<String, Applicant>, HubSpotError> {
    let pipelines = hs
        .read_raw(false, "/crm/v3/pipelines/0-421", &[], None)
        .await?;
    let status = pipelines.status;
    let pipelines = pipelines.body.ok_or(HubSpotError::Upstream { status })?;
    let stages: HashMap<&str, &str> = pipelines["results"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|p| p["stages"].as_array().into_iter().flatten())
        .filter_map(|s| Some((s["id"].as_str()?, s["label"].as_str()?)))
        .collect();
    let props = [
        "hs_createdate",
        "ouboshashimei",
        "ouboshashimei_kana",
        "hs_pipeline_stage",
        "nenrei",
        "seibetsu",
    ];
    Ok(hs
        .batch_read("0-421", ids, &props)
        .await?
        .into_iter()
        .map(|r| {
            let get = |k: &str| r.properties.get(k).and_then(|v| v.as_deref()).unwrap_or("");
            let applicant = Applicant {
                created: time(get("hs_createdate")),
                name: get("ouboshashimei").trim().to_owned(),
                kana: get("ouboshashimei_kana").trim().to_owned(),
                stage: stages
                    .get(get("hs_pipeline_stage"))
                    .map_or("", |s| s.trim())
                    .to_owned(),
                age: get("nenrei")
                    .parse::<f64>()
                    .ok()
                    .filter(|a| (15.0..100.0).contains(a))
                    .map(|a| a as u8),
                female: match get("seibetsu") {
                    "女" => Some(true),
                    "男" => Some(false),
                    _ => None,
                },
            };
            (r.id, applicant)
        })
        .collect())
}

impl Cache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn add(&self, page: Page, now: DateTime<FixedOffset>) {
        let mut inner = self.lock();
        let store = &mut inner.store;
        let text_from = now - Days::days(TEXT_DAYS);
        for id in page.dropped {
            store.mails.remove(&id);
        }
        for mut m in page.mails {
            if m.at < text_from {
                m.content.forget();
            }
            store.mails.insert(m.id.clone(), m);
        }
        for (owner, at) in page.senders {
            let last = store.senders.entry(owner).or_insert(at);
            *last = at.max(*last);
        }
    }
    async fn refresh(
        &self,
        hs: &HubSpotClient,
        ids: &[String],
        internal: &[String],
        now: DateTime<Utc>,
    ) -> Result<(), HubSpotError> {
        let now = jst(now);
        let (read_at, from) = {
            let inner = self.lock();
            (inner.store.read_at, inner.store.from)
        };
        let applicants = read_applicants(hs, ids).await?;
        self.lock().store.applicants = applicants;
        // 増えた分と、変わった分（予約から送信済みになったものなど）。初回は今日の 0 時から。
        let (property, since) = match read_at {
            Some(t) => (
                "hs_lastmodifieddate",
                jst(t) - Days::minutes(OVERLAP_MINUTES),
            ),
            None => ("hs_createdate", midnight(now.date_naive())),
        };
        self.add(read_mails(hs, property, since, now, internal).await?, now);
        {
            let mut inner = self.lock();
            inner.store.read_at = Some(now.with_timezone(&Utc));
            inner.store.from.get_or_insert(now.date_naive());
        }
        // 新しい日から 1 日ずつ。途中で失敗しても、読めた日は次に引き継ぐ。
        let mut day = from.unwrap_or(now.date_naive());
        while (now.date_naive() - day).num_days() < WINDOW_DAYS {
            let before = day - Days::days(1);
            let page = read_mails(
                hs,
                "hs_createdate",
                midnight(before),
                midnight(day),
                internal,
            )
            .await?;
            self.add(page, now);
            self.lock().store.from = Some(before);
            day = before;
        }
        // 窓の外を捨て、古い本文を手放す。
        let mut inner = self.lock();
        let store = &mut inner.store;
        let oldest = now.date_naive() - Days::days(WINDOW_DAYS);
        store.from = Some(oldest);
        store.mails.retain(|_, m| m.at.date_naive() >= oldest);
        store.senders.retain(|_, at| at.date_naive() >= oldest);
        for m in store.mails.values_mut() {
            if m.at < now - Days::days(TEXT_DAYS) {
                m.content.forget();
            }
        }
        Ok(())
    }
    /// 取引ごとの、応募が来たことの知らせ（`Kind::Report`）を送った日。手元に読めている分だけで、読み直しは始めない。
    pub(super) fn report_days(&self) -> HashMap<String, BTreeSet<NaiveDate>> {
        let mut out: HashMap<String, BTreeSet<NaiveDate>> = HashMap::new();
        for m in self.lock().store.mails.values() {
            if m.content.kind == Kind::Report {
                for d in &m.deals {
                    out.entry(d.clone()).or_default().insert(m.at.date_naive());
                }
            }
        }
        out
    }
    /// テスト用: 読み終えた状態にする（いま読んだことにする）。
    #[cfg(test)]
    pub(super) fn set_for_test(&self, mut store: Store) {
        store.read_at = Some(Utc::now());
        let mut inner = self.lock();
        inner.store = store;
        inner.tried = Some(Instant::now());
        inner.failed = false;
    }
    /// 古ければ裏で読み直しを始め、手元の分で答える。
    pub(super) fn view(
        self: &Arc<Self>,
        hs: &HubSpotClient,
        ids: Vec<String>,
        internal: Vec<String>,
        read: impl FnOnce(&Store, Status),
    ) {
        let mut inner = self.lock();
        let wait = if inner.failed { RETRY } else { REFRESH };
        if !inner.refreshing && inner.tried.is_none_or(|t| t.elapsed() >= wait) {
            inner.refreshing = true;
            let (cache, hs) = (self.clone(), hs.background());
            tokio::spawn(async move {
                let _task = crate::mem_watch::task("job_copy.report_mails");
                // 途中で落ちても「読み込み中」のまま残さない。
                struct Done(Arc<Cache>, bool);
                impl Drop for Done {
                    fn drop(&mut self) {
                        let mut inner = self.0.lock();
                        inner.refreshing = false;
                        inner.tried = Some(Instant::now());
                        inner.failed = !self.1;
                    }
                }
                let mut done = Done(cache.clone(), false);
                match cache.refresh(&hs, &ids, &internal, Utc::now()).await {
                    Ok(()) => done.1 = true,
                    Err(e) => {
                        tracing::warn!(error = client_error(e).1, "job-copy report mails failed")
                    }
                }
            });
        }
        let status = if inner.store.ready() {
            if inner.failed {
                Status::Stale
            } else if inner.store.old(Utc::now()) {
                Status::Updating
            } else {
                Status::Ready
            }
        } else if inner.failed && !inner.refreshing {
            Status::Failed
        } else {
            Status::Loading
        };
        read(&inner.store, status);
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Status {
    Ready,
    /// 前に読めた分はあるが、読み直しに失敗している。
    Stale,
    /// しばらく開かれていなかったので、空いた分を読んでいる（失敗ではない）。
    Updating,
    Loading,
    Failed,
}

impl Store {
    fn ready(&self) -> bool {
        self.from
            .zip(self.read_at)
            .is_some_and(|(from, at)| (jst(at).date_naive() - from).num_days() >= SCREEN_DAYS)
    }
    fn old(&self, now: DateTime<Utc>) -> bool {
        self.read_at
            .is_none_or(|t| now - t > Days::minutes(STALE_MINUTES))
    }
    /// 応募の時刻・氏名を読めているか。最後に読めたあとに入った応募は、まだ手元に無い。
    pub(super) fn applicant(&self, id: &str) -> Option<&Applicant> {
        self.applicants.get(id)
    }
    pub(super) fn from(&self) -> Option<NaiveDate> {
        self.from
    }
    pub(super) fn read_at(&self) -> Option<DateTime<Utc>> {
        self.read_at
    }
    /// この担当者の送信メールが HubSpot に残っているか。
    pub(super) fn logs(&self, owner: &str) -> bool {
        self.senders.contains_key(owner)
    }
    /// 突き合わせのための索引。`known` は案件管理が知っている取引か。
    pub(super) fn index(&self, known: impl Fn(&str) -> bool) -> Index<'_> {
        let mut index = Index::default();
        for m in self.mails.values() {
            let mut placed = false;
            for d in m.deals.iter().filter(|d| known(d)) {
                index.deal.entry(d).or_default().push(m);
                placed = true;
            }
            for s in &m.content.sheets {
                index.sheet.entry(s).or_default().push(m);
                placed = true;
            }
            for a in &m.to {
                if placed {
                    // この宛先がどの取引の人か。
                    for d in m.deals.iter().filter(|d| known(d)) {
                        index.people.entry(a).or_default().insert(d);
                    }
                } else {
                    index.loose.entry(a).or_default().push(m);
                }
            }
        }
        index
    }
}
#[derive(Default)]
pub(super) struct Index<'a> {
    deal: HashMap<&'a str, Vec<&'a Mail>>,
    sheet: HashMap<&'a str, Vec<&'a Mail>>,
    /// 取引にもシートにも結び付かないメール（宛先ごと）。
    loose: HashMap<&'a str, Vec<&'a Mail>>,
    people: HashMap<&'a str, BTreeSet<&'a str>>,
}
impl<'a> Index<'a> {
    /// 案件のメール（古い順）。取引・本文のシート・（この会社の取引だけでやり取りした）宛先で探す。
    pub(super) fn mails(
        &self,
        deals: &[&str],
        sheet: Option<&str>,
        ours: impl Fn(&str) -> bool,
    ) -> Vec<&'a Mail> {
        let mut found: Vec<&'a Mail> = deals
            .iter()
            .filter_map(|d| self.deal.get(d))
            .chain(sheet.and_then(|s| self.sheet.get(s)))
            .flatten()
            .copied()
            .collect();
        let to: BTreeSet<&str> = found
            .iter()
            .flat_map(|m| m.to.iter().map(String::as_str))
            .filter(|a| {
                self.people
                    .get(a)
                    .is_some_and(|deals| deals.iter().all(|d| ours(d)))
            })
            .collect();
        found.extend(to.iter().filter_map(|a| self.loose.get(a)).flatten());
        found.sort_by_key(|m| (m.at, std::ptr::from_ref(*m)));
        found.dedup_by(|a, b| std::ptr::eq(*a, *b));
        found
    }
}
/// 応募の知らせのうち、いちばん新しいもの（`mails` の番号）。
pub(super) fn last_report(mails: &[&Mail]) -> Option<usize> {
    mails.iter().rposition(|m| m.content.kind == Kind::Report)
}

#[cfg(test)]
#[path = "report_mails_tests.rs"]
mod tests;
