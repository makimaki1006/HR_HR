//! 会議番号が届かない開催を、Zoom の件名の会社名で契約中の拠点に付ける (Python の `consulting_mtg_mail/topic_link.py`)。
//!
//! コンサル営業のチームの人が開いた会議を Zoom のレポートで読み (控えを使う)、件名の会社名に合う
//! その日に契約中の拠点が 1 つに決まるときだけ付ける。迷ったら付けない。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{Duration, NaiveDate};
use serde_json::{json, Value};

use super::names::{company, company_core, compare, drop_office_word, squash, topic_key, Strength};
use super::resolver::{
    external_participants, match_site, Directory, Owner, Part, Picked, Resolver,
};
use super::text::{parse_ts, py_iso};
use super::zcache::{participants_path, quote, ZoomCache};
use futures::{StreamExt as _, TryStreamExt as _};

/// Zoom を一度に呼ぶ数
const ZOOM_WORKERS: usize = 6;

pub const TOPIC_LABEL: &str = "Zoomの件名の会社名で確認";
pub const NUMBER_LABEL: &str = "事実";
pub const TEAM: &str = "コンサル営業";
pub const WINDOW_DAYS: i64 = 175;
const STEP_DAYS: i64 = 29;
const REPOINT_TEXT: usize = 20000;

/// 会議の参加者を全ページ読む。読めなければ None (Python の `fetch_participants`)
pub async fn fetch_participants(
    cache: &ZoomCache<'_>,
    uuid: &str,
) -> Result<Option<Vec<Part>>, String> {
    let base = participants_path(uuid);
    let mut path = base.clone();
    let mut out: Vec<Part> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    loop {
        let r = cache.fetch(&path).await?;
        if r.status != 200 {
            return Ok(if out.is_empty() { None } else { Some(out) });
        }
        for p in r
            .body
            .get("participants")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let g = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let email = if g("user_email").is_empty() {
                g("email")
            } else {
                g("user_email")
            };
            out.push(Part {
                name: g("name"),
                email,
            });
        }
        let token = r
            .body
            .get("next_page_token")
            .and_then(Value::as_str)
            .unwrap_or("");
        if token.is_empty() {
            return Ok(Some(out));
        }
        if !seen.insert(token.to_string()) {
            return Err("参加者のページ送りが進みません".into());
        }
        path = format!("{base}&next_page_token={}", quote(token));
    }
}

/// レポートの窓 (30 日ずつ、終わりの日から 175 日前まで)
pub fn windows(end: NaiveDate) -> Vec<(NaiveDate, NaiveDate)> {
    let start = end - Duration::days(WINDOW_DAYS);
    let mut cur = start;
    let mut out = Vec::new();
    while cur <= end {
        let nxt = (cur + Duration::days(STEP_DAYS)).min(end);
        out.push((cur, nxt));
        cur = nxt + Duration::days(1);
    }
    out
}

/// チームの人が開いた会議 1 回
#[derive(Debug, Clone, Default)]
pub struct Meeting {
    pub uuid: String,
    pub meeting_id: String,
    pub start_jst: String,
    pub end_jst: String,
    pub headcount: i64,
    pub topic: String,
    pub host: String,
}

fn user_meetings_path(email: &str, a: NaiveDate, b: NaiveDate, token: &str) -> String {
    let e = quote(email).replace("%40", "@");
    let mut p = format!("/report/users/{e}/meetings?from={a}&to={b}&page_size=300");
    if !token.is_empty() {
        p.push_str(&format!("&next_page_token={}", quote(token)));
    }
    p
}

/// 1 人が窓の中で開いた会議 (uuid の並び、uuid → 会議)
async fn fetch_user_meetings(
    cache: &ZoomCache<'_>,
    email: &str,
    end: NaiveDate,
) -> Result<Vec<Meeting>, String> {
    let mut out: Vec<Meeting> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (a, b) in windows(end) {
        let mut token = String::new();
        loop {
            let r = cache
                .fetch(&user_meetings_path(email, a, b, &token))
                .await?;
            if r.status != 200 {
                break;
            }
            for m in r
                .body
                .get("meetings")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let start = parse_ts(m.get("start_time").and_then(Value::as_str).unwrap_or(""));
                let uuid = m.get("uuid").and_then(Value::as_str).unwrap_or("");
                let (Some(start), false) = (start, uuid.is_empty()) else {
                    continue;
                };
                let dur = m.get("duration").and_then(Value::as_i64).unwrap_or(0);
                let id = match m.get("id") {
                    Some(Value::Number(n)) => n.to_string(),
                    Some(Value::String(s)) => s.clone(),
                    _ => String::new(),
                };
                let mt = Meeting {
                    uuid: uuid.to_string(),
                    meeting_id: id,
                    start_jst: py_iso(&start),
                    end_jst: if dur != 0 {
                        py_iso(&(start + Duration::minutes(dur)))
                    } else {
                        String::new()
                    },
                    headcount: m
                        .get("participants_count")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                    topic: m
                        .get("topic")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    host: email.to_string(),
                };
                match at.get(uuid) {
                    Some(&i) => out[i] = mt,
                    None => {
                        at.insert(uuid.to_string(), out.len());
                        out.push(mt);
                    }
                }
            }
            token = r
                .body
                .get("next_page_token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if token.is_empty() {
                break;
            }
        }
    }
    Ok(out)
}

/// チームの人 (退職者を含む): メール → owner ID
pub fn team_hosts(owners: &[Owner]) -> BTreeMap<String, String> {
    owners
        .iter()
        .filter(|o| !o.email.is_empty() && o.teams.iter().any(|t| t == TEAM))
        .map(|o| (o.email.to_lowercase(), o.id.clone()))
        .collect()
}

/// 会議番号・共有の部屋で付けた開催 (Zoom 由来の行の元)
#[derive(Debug, Clone, Default)]
pub struct Fact {
    pub deal_id: String,
    pub date: String,
    pub certainty: String,
    pub zoom_meeting_id: String,
    pub start_jst: String,
    pub end_jst: String,
    pub uuid: String,
    pub period: String,
}

struct Linker<'a> {
    r: &'a Resolver,
    dir: &'a Directory,
    names: RefCell<HashMap<usize, Vec<(String, String)>>>,
    active: RefCell<HashMap<String, BTreeMap<String, Vec<usize>>>>,
}

impl<'a> Linker<'a> {
    fn names(&self, i: usize) -> Vec<(String, String)> {
        if let Some(v) = self.names.borrow().get(&i) {
            return v.clone();
        }
        let d = &self.r.deals[i];
        let mut v: Vec<(String, String)> = vec![company(&d.name)];
        if !d.kyoten_name.is_empty() {
            let k = company(&d.kyoten_name);
            if !v.contains(&k) {
                v.push(k);
            }
        }
        self.names.borrow_mut().insert(i, v.clone());
        v
    }

    /// 拠点 → その日に契約がある取引
    fn active(&self, day: &str) -> BTreeMap<String, Vec<usize>> {
        if let Some(v) = self.active.borrow().get(day) {
            return v.clone();
        }
        let mut out: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, d) in self.r.deals.iter().enumerate() {
            if d.in_force(day) {
                out.entry(self.r.sites[i].clone()).or_default().push(i);
            }
        }
        self.active
            .borrow_mut()
            .insert(day.to_string(), out.clone());
        out
    }

    /// 拠点 → 合い方 (いちばん強い合い方だけ)
    fn matches(&self, key: &(String, String), day: &str) -> BTreeMap<String, Strength> {
        let mut found: BTreeMap<String, Strength> = BTreeMap::new();
        for (site, ids) in self.active(day) {
            let mut best: Option<Strength> = None;
            for &i in &ids {
                for n in self.names(i) {
                    let s = compare(key, &n);
                    if s == Some(Strength::Exact) || (s.is_some() && best.is_none()) {
                        best = s;
                    }
                }
            }
            if let Some(b) = best {
                found.insert(site, b);
            }
        }
        let exact: BTreeMap<String, Strength> = found
            .iter()
            .filter(|(_, v)| **v == Strength::Exact)
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        if exact.is_empty() {
            found
        } else {
            exact
        }
    }

    fn office_named(&self, key: &(String, String), site: &str, day: &str) -> bool {
        self.active(day).get(site).into_iter().flatten().any(|&i| {
            self.names(i).iter().any(|(c, o)| {
                !o.is_empty() && compare(key, &(c.clone(), o.clone())) == Some(Strength::Exact)
            })
        })
    }

    fn core_names(&self, site: &str, day: &str) -> BTreeSet<String> {
        let mut cores = BTreeSet::new();
        for &i in self.active(day).get(site).into_iter().flatten() {
            let d = &self.r.deals[i];
            cores.insert(company_core(&d.name));
            cores.insert(company_core(&d.kyoten_name));
        }
        cores
            .into_iter()
            .filter(|c| c.chars().count() >= 3)
            .collect()
    }

    fn sister_sites(&self, site: &str, day: &str) -> Vec<String> {
        let mut out: BTreeSet<String> = self
            .dir
            .sister_sites_in_force(self.r, site, day)
            .into_iter()
            .collect();
        let mine = self.core_names(site, day);
        for s in self.active(day).keys() {
            if s != site && !mine.is_disjoint(&self.core_names(s, day)) {
                out.insert(s.clone());
            }
        }
        out.into_iter().collect()
    }

    fn place_words(&self, site: &str, day: &str) -> BTreeSet<String> {
        let mut words = BTreeSet::new();
        for &i in self.active(day).get(site).into_iter().flatten() {
            let d = &self.r.deals[i];
            for n in [&d.name, &d.kyoten_name] {
                let w = drop_office_word(&company(n).1);
                if w.chars().count() >= 2 {
                    words.insert(w);
                }
            }
        }
        words
    }

    fn contact_addresses(&self, site: &str, day: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for &i in self.active(day).get(site).into_iter().flatten() {
            for c in self
                .dir
                .contacts
                .get(&self.r.deals[i].id)
                .into_iter()
                .flatten()
            {
                if !c.email.is_empty() {
                    out.insert(c.email.to_lowercase());
                }
            }
        }
        out
    }

    /// 番号で付いた開催を、件名と番号のメールの両方が同じ会社の別の拠点を指すとき移す (Python の `repoint`)
    fn repoint(
        &self,
        m: &Meeting,
        fact: &Fact,
        mails: &[RepointMail],
    ) -> Option<(String, &'static str)> {
        let key = topic_key(&m.topic)?;
        let day = m.start_jst.get(..10).unwrap_or(&m.start_jst).to_string();
        let found = self.matches(&key, &day);
        let cur = self.r.site_of.get(&fact.deal_id)?.clone();
        if found.is_empty() || found.contains_key(&cur) {
            return None;
        }
        let active = self.active(&day);
        let mut sis: BTreeSet<String> = self.sister_sites(&cur, &day).into_iter().collect();
        let cur_cores = self.core_names(&cur, &day);
        for s in active.keys() {
            if *s != cur && !cur_cores.is_disjoint(&self.core_names(s, &day)) {
                sis.insert(s.clone());
            }
        }
        let own: BTreeSet<String> = if cur_cores.is_empty() {
            let d = self.r.deal(&fact.deal_id)?;
            [company_core(&d.name)].into_iter().collect()
        } else {
            cur_cores
        };
        let near: Vec<&String> = found
            .keys()
            .filter(|s| sis.contains(*s) || !own.is_disjoint(&self.core_names(s, &day)))
            .collect();
        if near.len() != 1 {
            return None;
        }
        let target = near[0].clone();
        let mut pc = if active.contains_key(&cur) {
            self.place_words(&cur, &day)
        } else {
            BTreeSet::new()
        };
        let pt = self.place_words(&target, &day);
        if pc.is_empty() {
            let d = self.r.deal(&fact.deal_id)?;
            let w = drop_office_word(&company(&d.name).1);
            if !w.is_empty() {
                pc.insert(w);
            }
        }
        let ec = if active.contains_key(&cur) {
            self.contact_addresses(&cur, &day)
        } else {
            BTreeSet::new()
        };
        let et = self.contact_addresses(&target, &day);
        let (mut hit_cur, mut hit_tgt) = (false, false);
        for mail in mails {
            let body: String = mail.text.chars().take(REPOINT_TEXT).collect();
            let text = squash(&format!("{}{}", mail.subject, body));
            let w_cur = pc.iter().any(|w| text.contains(&squash(w)));
            let w_tgt = pt.iter().any(|w| text.contains(&squash(w)));
            let addrs: Vec<String> = format!("{};{}", mail.to, mail.from)
                .split([';', ','])
                .map(|a| a.trim().to_lowercase())
                .filter(|a| a.contains('@'))
                .collect();
            let ext: Vec<&String> = addrs.iter().filter(|a| !self.dir.is_internal(a)).collect();
            let to_cur = ext.iter().any(|a| ec.contains(*a) && !et.contains(*a));
            let to_tgt = ext.iter().any(|a| et.contains(*a) && !ec.contains(*a));
            hit_cur |= w_cur || to_cur;
            hit_tgt |= w_tgt || to_tgt;
        }
        if !hit_tgt || hit_cur {
            return None;
        }
        let p = self.r.pick(&target, "", &m.start_jst, "", "", false)?;
        Some((self.r.deals[p.deal].id.clone(), p.period))
    }

    /// `sites` のうち、参加者のドメイン・名字・会社名が当たる拠点
    fn participant_sites(
        &self,
        sites: &[String],
        ext: &[Part],
        day: &str,
        office_only: bool,
    ) -> BTreeSet<String> {
        let act = self.active(day);
        let profiles: Vec<(&String, super::resolver::Profile)> = sites
            .iter()
            .map(|s| {
                let ids: Vec<String> = act
                    .get(s)
                    .into_iter()
                    .flatten()
                    .map(|&i| self.r.deals[i].id.clone())
                    .collect();
                (s, self.dir.unique_profile(self.r, s, &ids))
            })
            .collect();
        let mut counts: HashMap<&String, usize> = HashMap::new();
        for (_, p) in &profiles {
            for x in &p.surnames {
                *counts.entry(x).or_default() += 1;
            }
        }
        let unique: HashSet<String> = counts
            .into_iter()
            .filter(|(_, n)| *n == 1)
            .map(|(s, _)| s.clone())
            .collect();
        let mut found = BTreeSet::new();
        for (s, p) in &profiles {
            let (a, b) = match_site(p, ext, &unique, self.dir);
            if !a.is_empty()
                || b.iter().any(|x| x.starts_with("名字:"))
                || (!b.is_empty() && !office_only)
            {
                found.insert((*s).clone());
            }
        }
        found
    }
}

/// 件名での判定 1 回
struct Decided {
    status: &'static str,
    value: Value,
    picked: Option<Picked>,
}

/// 番号のメール (件名・本文の頭・宛先) (`repoint_mails.jsonl` の 1 行)
#[derive(Debug, Clone, Default)]
pub struct RepointMail {
    pub subject: String,
    pub text: String,
    pub to: String,
    pub from: String,
}

/// 件名での結び付けの結果
pub struct TopicOutcome {
    pub rows: Vec<Fact>,
    pub waiting: Vec<Value>,
    pub repointed: HashMap<String, (String, &'static str)>,
    pub report: Value,
}

/// チームの人の会議を読み、まだ取引に付いていない開催を件名で判定する (Python の `topic_link.run`)
pub async fn run(
    cache: &ZoomCache<'_>,
    r: &Resolver,
    dir: &Directory,
    owners: &[Owner],
    existing: &[Fact],
    end: NaiveDate,
    mails_for_mid: &dyn Fn(&str) -> Vec<RepointMail>,
) -> Result<TopicOutcome, String> {
    let hosts = team_hosts(owners);
    // 会議の一覧 (uuid が重なれば後の人で上書きし、並びは最初に出た位置)
    let mut meetings: Vec<Meeting> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    // 一度に呼ぶ数は Python の `topic_link` (6 本) に合わせる。並びは入れた順のまま
    let lists: Vec<_> =
        futures::stream::iter(hosts.keys().map(|e| fetch_user_meetings(cache, e, end)))
            .buffered(ZOOM_WORKERS)
            .try_collect()
            .await?;
    for lst in lists {
        for m in lst {
            match at.get(&m.uuid) {
                Some(&i) => meetings[i] = m,
                None => {
                    at.insert(m.uuid.clone(), meetings.len());
                    meetings.push(m);
                }
            }
        }
    }
    let mut have: HashMap<&str, &Fact> = HashMap::new();
    for f in existing {
        have.insert(f.uuid.as_str(), f);
    }
    let linker = Linker {
        r,
        dir,
        names: RefCell::new(HashMap::new()),
        active: RefCell::new(HashMap::new()),
    };
    let mut todo: Vec<&Meeting> = meetings.iter().filter(|m| m.headcount >= 2).collect();
    todo.sort_by(|a, b| a.start_jst.cmp(&b.start_jst));
    let named = |m: &Meeting| -> BTreeMap<String, Strength> {
        topic_key(&m.topic)
            .map(|k| linker.matches(&k, m.start_jst.get(..10).unwrap_or("")))
            .unwrap_or_default()
    };
    let mut parts_cache: HashMap<String, Option<Vec<Part>>> = HashMap::new();
    let fresh: Vec<&&Meeting> = todo
        .iter()
        .filter(|m| !have.contains_key(m.uuid.as_str()) && !named(m).is_empty())
        .collect();
    let got: Vec<_> =
        futures::stream::iter(fresh.iter().map(|m| fetch_participants(cache, &m.uuid)))
            .buffered(ZOOM_WORKERS)
            .try_collect()
            .await?;
    for (m, p) in fresh.iter().zip(got) {
        parts_cache.insert(m.uuid.clone(), p);
    }
    let mut rows = Vec::new();
    let mut waiting = Vec::new();
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut repointed = HashMap::new();
    let mut disagree = 0u64;
    for m in &todo {
        if let Some(fact) = have.get(m.uuid.as_str()) {
            *counts.entry("already_linked".into()).or_default() += 1;
            let found = named(m);
            if !found.is_empty()
                && r.site_of
                    .get(&fact.deal_id)
                    .is_some_and(|s| !found.contains_key(s))
            {
                disagree += 1;
            }
            if fact.certainty == NUMBER_LABEL && !fact.zoom_meeting_id.is_empty() {
                if let Some(moved) = linker.repoint(m, fact, &mails_for_mid(&fact.zoom_meeting_id))
                {
                    repointed.insert(m.uuid.clone(), moved);
                }
            }
            continue;
        }
        let host_owner = hosts
            .get(&m.host.to_lowercase())
            .cloned()
            .unwrap_or_default();
        if !parts_cache.contains_key(&m.uuid) {
            // 件名で拠点が出なかった会議は参加者を読まない (判定の途中で要るときだけ読む)
            if !named(m).is_empty() {
                let p = fetch_participants(cache, &m.uuid).await?;
                parts_cache.insert(m.uuid.clone(), p);
            }
        }
        let d = decide(
            &linker,
            m,
            &host_owner,
            parts_cache.get(&m.uuid).cloned().flatten(),
        );
        *counts.entry(d.status.into()).or_default() += 1;
        match d.status {
            "linked" => {
                let p = d.picked.expect("linked");
                rows.push(Fact {
                    deal_id: r.deals[p.deal].id.clone(),
                    date: m.start_jst.get(..10).unwrap_or("").to_string(),
                    certainty: TOPIC_LABEL.to_string(),
                    zoom_meeting_id: m.meeting_id.clone(),
                    start_jst: m.start_jst.clone(),
                    end_jst: m.end_jst.clone(),
                    uuid: m.uuid.clone(),
                    period: p.period.to_string(),
                });
            }
            "ambiguous" | "internal_only" | "no_participants" => waiting.push(d.value),
            _ => {}
        }
    }
    let report = json!({"hosts": hosts.len(), "meetings_read": meetings.len(), "meetings_eligible": todo.len(),
                        "status": counts, "linked_rows": rows.len(), "repointed": repointed.len(),
                        "already_linked_disagree": disagree});
    Ok(TopicOutcome {
        rows,
        waiting,
        repointed,
        report,
    })
}

/// 1 回の判定 (Python の `Linker.decide`)。`parts` は件名で拠点が出たときだけ読んである
fn decide(lk: &Linker, m: &Meeting, host_owner: &str, parts: Option<Vec<Part>>) -> Decided {
    let day = m.start_jst.get(..10).unwrap_or("").to_string();
    let base = json!({"uuid": m.uuid, "meeting_id": m.meeting_id, "start_jst": m.start_jst, "topic": m.topic});
    let with = |status: &'static str, extra: Value| {
        let mut v = base.clone();
        if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            o.insert("status".into(), json!(status));
            for (k, x) in e {
                o.insert(k.clone(), x.clone());
            }
        }
        Decided {
            status,
            value: v,
            picked: None,
        }
    };
    let Some(key) = topic_key(&m.topic) else {
        return with("skip", json!({"reason": "件名に会社名がない"}));
    };
    let found = lk.matches(&key, &day);
    if found.is_empty() {
        return with(
            "no_match",
            json!({"reason": "件名の会社名に合う契約中の拠点がない"}),
        );
    }
    let mut sites: Vec<String> = found.keys().cloned().collect();
    let mut how = "件名".to_string();
    let act = lk.active(&day);
    if sites.len() > 1 {
        let host: BTreeSet<String> = if host_owner.is_empty() {
            BTreeSet::new()
        } else {
            sites
                .iter()
                .filter(|s| {
                    act.get(*s)
                        .into_iter()
                        .flatten()
                        .any(|&i| lk.r.deals[i].owner == host_owner)
                })
                .cloned()
                .collect()
        };
        let mut ab: BTreeSet<String> = BTreeSet::new();
        if let Some(p) = parts.as_ref().filter(|p| !p.is_empty()) {
            let (ext, _) = external_participants(p, lk.dir);
            ab = lk.participant_sites(&sites, &ext, &day, false);
        }
        let mut left: BTreeSet<String> = if host.is_empty() {
            sites.iter().cloned().collect()
        } else {
            host.clone()
        };
        if !ab.is_empty() {
            let inter: BTreeSet<String> = left.intersection(&ab).cloned().collect();
            left = inter;
        }
        let clash = !host.is_empty() && !ab.is_empty() && host.is_disjoint(&ab);
        if clash {
            left.clear();
        }
        if left.len() != 1 {
            let reason = if clash {
                "ホストの担当と参加者の根拠が食い違う"
            } else {
                "同じ会社の拠点が複数あり、ホスト・参加者でも一つに決まらない"
            };
            return with(
                "ambiguous",
                json!({"reason": reason, "candidates": sites, "host_sites": host, "participant_sites": ab}),
            );
        }
        sites = left.into_iter().collect();
        let mut parts_how = vec!["件名"];
        if !host.is_empty() {
            parts_how.push("ホスト");
        }
        if !ab.is_empty() {
            parts_how.push("参加者");
        }
        how = parts_how.join("+");
    }
    let site = sites[0].clone();
    let Some(parts) = parts else {
        return with(
            "no_participants",
            json!({"reason": "参加者を取得できない", "site": site}),
        );
    };
    let (ext, _) = external_participants(&parts, lk.dir);
    if ext.is_empty() {
        return with(
            "internal_only",
            json!({"reason": "社内の参加者のみ", "site": site}),
        );
    }
    let sisters = lk.sister_sites(&site, &day);
    if !sisters.is_empty() {
        let mut cands = vec![site.clone()];
        cands.extend(sisters.iter().cloned());
        let ps = lk.participant_sites(&cands, &ext, &day, true);
        if how == "件名" && lk.office_named(&key, &site, &day) {
            if !ps.is_empty() && !ps.contains(&site) {
                return with(
                    "ambiguous",
                    json!({"candidates": cands, "reason": "件名の拠点名と参加者の根拠が食い違う", "participant_sites": ps}),
                );
            }
        } else if ps != [site.clone()].into_iter().collect::<BTreeSet<_>>() {
            return with(
                "ambiguous",
                json!({"candidates": cands, "reason": "同じ法人の別拠点にも契約があり、参加者の根拠でこの拠点に決められない"}),
            );
        }
    }
    let Some(p) = lk.r.pick(&site, "", &m.start_jst, "", "", false) else {
        return with(
            "ambiguous",
            json!({"reason": "その日の本契約を一つに決められない", "candidates": [site]}),
        );
    };
    let mut d = with(
        "linked",
        json!({"site": site, "deal_id": lk.r.deals[p.deal].id, "basis": how}),
    );
    d.picked = Some(p);
    d
}

/// 件名で付けた行のうち、会議が Zoom のレポートの窓より古くなったものを前回の表から残す
/// (Python の `carry_outside_window`)。`have` は今回作った行の uuid
pub fn carry_outside_window(
    old: &[BTreeMap<String, String>],
    end: NaiveDate,
    have: &HashSet<String>,
    r: &Resolver,
) -> Vec<BTreeMap<String, String>> {
    let first = (end - Duration::days(WINDOW_DAYS)).to_string();
    old.iter()
        .filter(|row| {
            let g = |k: &str| row.get(k).map(String::as_str).unwrap_or("");
            g("certainty") == TOPIC_LABEL
                && !g("uuid").is_empty()
                && !have.contains(g("uuid"))
                && g("start_jst").get(..10).unwrap_or(g("start_jst")) < first.as_str()
                && r.deal(g("deal_id")).is_some_and(|d| !d.not_target())
        })
        .cloned()
        .collect()
}
