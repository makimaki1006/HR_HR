//! 応募の報告に当たるメールの読み取りと、応募 1 件ごとの突き合わせ（読み取りだけ）。
//!
//! HubSpot に残った送信メールを直接読む。初回は 1 日ずつさかのぼって `WINDOW_DAYS` 日分、
//! 以降は画面が開かれている間だけ `REFRESH` おきに、増えた分だけを `Background` の優先度で読む。
//! プロセス内にだけ持ち（単一インスタンス前提）、本文と応募者の名前は突き合わせにだけ使って、応答にもログにも出さない。
use super::*;
use crate::hubspot::{HubSpotClient, HubSpotError};
use chrono::{DateTime, Duration as Days, FixedOffset, NaiveDate, Utc};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Instant;

/// 「最後の報告」を探す日数。
const WINDOW_DAYS: i64 = 30;
/// 一覧を出すのに要る日数（応募の 7 日 + 1）。本文もこの日数だけ持つ。
const TEXT_DAYS: i64 = 8;
const REFRESH: Duration = Duration::from_secs(5 * 60);
const RETRY: Duration = Duration::from_secs(60);
/// 検索への反映の遅れと、取引への関連付けの遅れの分を重ねて読む。
const OVERLAP_MINUTES: i64 = 30;
/// 選考が進んでいて、顧客が応募者を知っているステージ。
const PROGRESSED: [&str; 7] = [
    "書類選考中",
    "面接日程調整中",
    "面接日確定",
    "面接進行中",
    "内定",
    "入社",
    "面接不採用",
];
/// 報告が要るかを担当が決めるステージ。
const SCREENED: [&str; 3] = ["ペルソナ外", "BPO案件対象外", "連絡不能"];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}
/// 返信に付く、前のメールの引用の始まり。
static QUOTE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?s)\d{4}年\d{1,2}月\d{1,2}日\s*[(（][^)）]*[)）].{0,120}?[:：]\s*(?:>|$)|-{3,}\s*Original|\n\s*From\s*[:：]|\n\s*差出人\s*[:：]|\n\s*>|On .{5,80}wrote:",
    )
});
static HOLIDAY: LazyLock<Regex> = LazyLock::new(|| re("年末年始|休業"));
static GREETING: LazyLock<Regex> = LazyLock::new(|| re("御礼|お礼|ご挨拶"));
/// 応募者本人に宛てたメール。
static TO_APPLICANT: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"ご?応募(?:いただき|頂き|くださり)?[、 　]*(?:誠に)?ありがとう|採用(?:担当)?窓口|面接のご案内|履歴書(?:送付|提出)のお願い",
    )
});
/// 「応募が発生した際は」のような、これからの話。
static WHEN: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"応募(?:者)?(?:様|さま|の方)?[^。\n]{0,24}?(?:発生(?:いた|致)?し?(?:まし)?た|発生する|あ(?:っ|りまし)た)(?:ら|際|場合|時)",
    )
});
static ARRIVED: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"応募(?:者)?(?:様|さま|の方)?[^。\n]{0,24}?(?:発生(?:いた|致)?し?(?:まし)?た|発生(?:しており|いたしており|があり|がござい|のご|して)|ございました|入りました|入っており|ありまし|頂戴|届きました|来ました|きました)|応募[^。\n]{0,16}?\d+\s*[名件][^。\n]{0,12}?(?:発生|ござい|あり|入)",
    )
});
/// 「応募者より返信がございました」のような、来たのが応募でないもの。
static ANSWER: LazyLock<Regex> =
    LazyLock::new(|| re("返信|連絡|回答|返答|質問|希望|辞退|キャンセル|日程"));
static NEW_ONE: LazyLock<Regex> = LazyLock::new(|| re(r"(?:新た|新規|追加)[^。\n]{0,16}?応募"));
static SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"応募(?:者)?(?:様)?(?:の)?(?:発生|連絡|のご連絡|のお知らせ|のご報告|のご案内|がありました|がございました)|応募者(?:様)?(?:について|につきまして|に関して|の件|情報|のご?情報)?(?:】|$|\s|_|＿)|(?:先行|選考)スタート",
    )
});
static REPLY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*(?:re|fw|fwd)\s*[:：]"));
static ABOUT: LazyLock<Regex> = LazyLock::new(|| re("応募|面接|選考|書類|求職者|候補者|内定"));
static SHEET: LazyLock<Regex> =
    LazyLock::new(|| re(r"spreadsheets/(?:u/\d+/)?d/([A-Za-z0-9_-]{20,})"));

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// 応募が来たことの知らせ。
    Report,
    /// 面接の日程・書類など、応募者についてのほかの連絡。名前が合う応募だけの根拠にする。
    About,
}
fn own_text(text: &str) -> &str {
    QUOTE.find(text).map_or(text, |m| &text[..m.start()])
}
fn arrived(text: &str) -> bool {
    let text = WHEN.replace_all(text, "");
    ARRIVED
        .find_iter(&text)
        .any(|m| !ANSWER.is_match(m.as_str()))
        || NEW_ONE.find_iter(&text).any(|m| {
            let next: String = text[m.end()..].chars().take(10).collect();
            !next.contains("獲得") && !next.contains('増')
        })
}
/// 返信の引用を除いた本文（`own`）と件名から決める。応募者・休業のお知らせなどは None。
fn kind(subject: &str, own: &str) -> Option<Kind> {
    let head: String = own.chars().take(160).collect();
    let reply = REPLY.is_match(subject);
    if (HOLIDAY.is_match(subject) && !reply)
        || TO_APPLICANT.is_match(subject)
        || TO_APPLICANT.is_match(&head)
    {
        return None;
    }
    if (arrived(own) && !GREETING.is_match(subject)) || (!reply && SUBJECT.is_match(subject)) {
        return Some(Kind::Report);
    }
    (ABOUT.is_match(subject) || ABOUT.is_match(own)).then_some(Kind::About)
}

pub(super) struct Mail {
    pub(super) at: DateTime<FixedOffset>,
    pub(super) subject: String,
    kind: Kind,
    deals: Vec<String>,
    sheets: Vec<String>,
    /// 社外の宛先。
    to: Vec<String>,
    /// 名前を探す文（空白を除いた件名と本文）。古いメールでは空。
    text: String,
}
#[derive(Clone, Default)]
struct Applicant {
    created: Option<DateTime<FixedOffset>>,
    name: String,
    stage: String,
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
fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}
fn text<'a>(props: &'a Value, key: &str) -> &'a str {
    props[key].as_str().unwrap_or("")
}

/// 1 通の中身を、突き合わせに要る形だけにする。対象外（社内だけ・送れなかった・応募と関係ない）は None。
fn mail(props: &Value, internal: &[String]) -> Option<Mail> {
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
    let own = own_text(text(props, "hs_email_text"));
    Some(Mail {
        at: time(text(props, "hs_timestamp"))?,
        kind: kind(subject, own)?,
        deals: vec![],
        sheets: SHEET.captures_iter(own).map(|c| c[1].to_owned()).collect(),
        to,
        text: compact(&format!("{subject}\n{own}")),
        subject: subject.to_owned(),
    })
}

type Page = (Vec<(String, Mail)>, HashMap<String, DateTime<FixedOffset>>);
/// HubSpot に残った時刻が `from` 以降・`to` より前の送信メール。
async fn read_mails(
    hs: &HubSpotClient,
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
    internal: &[String],
) -> Result<Page, HubSpotError> {
    let (mut mails, mut senders): Page = Default::default();
    let mut after: Option<String> = None;
    loop {
        let mut body = json!({
            "filterGroups": [{"filters": [
                {"propertyName": "hs_email_direction", "operator": "EQ", "value": "EMAIL"},
                {"propertyName": "hs_createdate", "operator": "GTE", "value": from.timestamp_millis().to_string()},
                {"propertyName": "hs_createdate", "operator": "LT", "value": to.timestamp_millis().to_string()},
            ]}],
            "sorts": [{"propertyName": "hs_createdate", "direction": "ASCENDING"}],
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
                let last = senders.entry(owner.to_owned()).or_insert(at);
                *last = at.max(*last);
            }
            if let Some(m) = mail(props, internal) {
                mails.push((id.to_owned(), m));
            }
        }
        after = page["paging"]["next"]["after"].as_str().map(str::to_owned);
        if after.is_none() {
            break;
        }
    }
    let ids: Vec<String> = mails.iter().map(|(id, _)| id.clone()).collect();
    if !ids.is_empty() {
        let mut deals = hs.batch_association_ids("emails", "deals", &ids).await?;
        for (id, m) in &mut mails {
            m.deals = deals.remove(id).unwrap_or_default();
        }
    }
    Ok((mails, senders))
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
    let props = ["hs_createdate", "ouboshashimei", "hs_pipeline_stage"];
    Ok(hs
        .batch_read("0-421", ids, &props)
        .await?
        .into_iter()
        .map(|r| {
            let get = |k: &str| r.properties.get(k).and_then(|v| v.as_deref()).unwrap_or("");
            let applicant = Applicant {
                created: time(get("hs_createdate")),
                name: get("ouboshashimei").trim().to_owned(),
                stage: stages
                    .get(get("hs_pipeline_stage"))
                    .map_or("", |s| s.trim())
                    .to_owned(),
            };
            (r.id, applicant)
        })
        .collect())
}

impl Cache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn add(&self, (mails, senders): Page, now: DateTime<FixedOffset>) {
        let mut inner = self.lock();
        let store = &mut inner.store;
        let text_from = now - Days::days(TEXT_DAYS);
        for (id, mut m) in mails {
            if m.at < text_from {
                m.text = String::new();
            }
            store.mails.insert(id, m);
        }
        for (owner, at) in senders {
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
        // 増えた分。初回は今日の 0 時から。
        let since = read_at.map_or(midnight(now.date_naive()), |t| {
            jst(t) - Days::minutes(OVERLAP_MINUTES)
        });
        self.add(read_mails(hs, since, now, internal).await?, now);
        {
            let mut inner = self.lock();
            inner.store.read_at = Some(now.with_timezone(&Utc));
            inner.store.from.get_or_insert(now.date_naive());
        }
        // 新しい日から 1 日ずつ。途中で失敗しても、読めた日は次に引き継ぐ。
        let mut day = from.unwrap_or(now.date_naive());
        while (now.date_naive() - day).num_days() < WINDOW_DAYS {
            let before = day - Days::days(1);
            let page = read_mails(hs, midnight(before), midnight(day), internal).await?;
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
                m.text = String::new();
            }
        }
        Ok(())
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
            Status::Ready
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
    Loading,
    Failed,
}

/// 応募 1 件の、顧客への報告の手がかり。
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Evidence {
    /// 応募のあとに、応募の知らせか、その人の名前が入った連絡がある。
    Mail,
    /// 選考が進んでいる。
    Stage,
    /// 同じ日に知らせがあるが、応募が HubSpot に入るより前。
    Earlier,
    None,
    /// 記録は無いが、報告が要るかを担当が決めるステージ。
    Screened,
}
impl Store {
    fn ready(&self) -> bool {
        self.from
            .zip(self.read_at)
            .is_some_and(|(from, at)| (jst(at).date_naive() - from).num_days() >= TEXT_DAYS)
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
            for s in &m.sheets {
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
    /// 応募（日付と ID）ごとの手がかり。`mails` はこの案件のメール（古い順）。
    pub(super) fn evidence(&self, apps: &[(NaiveDate, String)], mails: &[&Mail]) -> Vec<Evidence> {
        let people: Vec<Applicant> = apps
            .iter()
            .map(|(_, id)| self.applicants.get(id).cloned().unwrap_or_default())
            .collect();
        apps.iter()
            .zip(&people)
            .map(|((day, _), who)| {
                let since = || mails.iter().filter(|m| m.at.date_naive() >= *day);
                if since().any(|m| names(&who.name, &m.text)) {
                    return Evidence::Mail;
                }
                // 名前を挙げた知らせは、挙げた人だけの根拠にする。
                let mut general = since()
                    .filter(|m| m.kind == Kind::Report)
                    .filter(|m| !people.iter().any(|p| names(&p.name, &m.text)))
                    .peekable();
                let created = who.created.unwrap_or(midnight(*day + Days::days(1)));
                let earlier = general.peek().is_some();
                if general.any(|m| m.at >= created) {
                    Evidence::Mail
                } else if PROGRESSED.contains(&who.stage.as_str()) {
                    Evidence::Stage
                } else if earlier {
                    Evidence::Earlier
                } else if SCREENED.contains(&who.stage.as_str()) {
                    Evidence::Screened
                } else {
                    Evidence::None
                }
            })
            .collect()
    }
}
/// 文の中に応募者の名前があるか。名字だけのときは敬称が続くものに限る。
fn names(name: &str, text: &str) -> bool {
    let full = compact(name);
    if full.chars().count() >= 3 && text.contains(&full) {
        return true;
    }
    let mut parts = name.split_whitespace();
    let (Some(family), Some(_)) = (parts.next(), parts.next()) else {
        return false;
    };
    family.chars().count() >= 2
        && ["様", "さま", "さん", "氏"]
            .iter()
            .any(|h| text.contains(&format!("{family}{h}")))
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
pub(super) fn last_report<'a>(mails: &[&'a Mail]) -> Option<&'a Mail> {
    mails.iter().rev().find(|m| m.kind == Kind::Report).copied()
}

#[cfg(test)]
#[path = "report_mails_tests.rs"]
mod tests;
