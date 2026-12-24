//! 開催した会議を拠点の契約に付ける決まり。
//!
//! Python の `consulting_mtg/link_zero.Resolver` (取引の会社キー)、`consulting_mtg_mail/zoom_assignment.HistoryResolver`
//! (拠点・会議番号からの付け先・件名との食い違い)、`consulting_mtg_mail/shared_room.py`
//! (共有の部屋を参加者で決める) と同じ。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::{json, Value};

use super::names::{
    company, corp_core, generic, is_ancillary, name_key, not_a_meeting_target, period, sr_norm,
    topic_company, topic_name, OFFICE_WORD,
};
use crate::consulting_sync::Table;

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

fn ok(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

/// 納品管理の取引 (`CS_取引` の行から)
#[derive(Debug, Clone, Default)]
pub struct Deal {
    pub id: String,
    pub name: String,
    pub stage: String,
    pub start: String,
    pub end: String,
    pub kyoten_key: String,
    pub kyoten_name: String,
    pub display_name: String,
    pub houjin: String,
    pub houjin_resolved: String,
    pub code: String,
    pub contract_type: String,
    pub contract_kind: String,
    pub owner: String,
}

impl Deal {
    pub fn in_force(&self, day: &str) -> bool {
        period(&self.start, &self.end, day)
    }
    pub fn not_target(&self) -> bool {
        not_a_meeting_target(
            &self.name,
            &self.contract_type,
            &self.contract_kind,
            &self.stage,
        )
    }
    /// 法人番号 (`houjin_resolved` が無ければ `houjin`)
    pub fn corp(&self) -> &str {
        if self.houjin_resolved.is_empty() {
            &self.houjin
        } else {
            &self.houjin_resolved
        }
    }
    pub fn start10(&self) -> &str {
        self.start.get(..10).unwrap_or(&self.start)
    }
    pub fn end10(&self) -> &str {
        self.end.get(..10).unwrap_or(&self.end)
    }
}

/// `CS_取引` の表から取引の一覧 (表の並びのまま)
pub fn deals_from(t: &Table) -> Vec<Deal> {
    let ix = |n: &str| t.cols.iter().position(|c| c == n);
    let cols = [
        "deal_id",
        "dealname",
        "dealstage",
        "contract_start_date",
        "contract_expiration_date",
        "kyoten_key",
        "kyoten_name",
        "display_name",
        "houjin",
        "houjin_resolved",
        "code_of_customer",
        "contract_type",
        "contract_kind",
        "hubspot_owner_id",
    ];
    let idx: Vec<Option<usize>> = cols.iter().map(|c| ix(c)).collect();
    t.rows
        .iter()
        .map(|r| {
            let g = |i: usize| idx[i].and_then(|j| r.get(j)).cloned().unwrap_or_default();
            Deal {
                id: g(0),
                name: g(1),
                stage: g(2),
                start: g(3),
                end: g(4),
                kyoten_key: g(5),
                kyoten_name: g(6),
                display_name: g(7),
                houjin: g(8),
                houjin_resolved: g(9),
                code: g(10),
                contract_type: g(11),
                contract_kind: g(12),
                owner: g(13),
            }
        })
        .filter(|d| !d.id.is_empty())
        .collect()
}

/// 選んだ契約と、開催日と契約の関係 (`_zoom_period`)
#[derive(Debug, Clone)]
pub struct Picked {
    pub deal: usize,
    pub period: &'static str,
}

/// 会議を拠点の契約に付ける (Python の `HistoryResolver`)
pub struct Resolver {
    pub deals: Vec<Deal>,
    pub by_id: HashMap<String, usize>,
    /// 取引 → 拠点
    pub sites: Vec<String>,
    pub site_of: HashMap<String, String>,
    /// 拠点 → その拠点の取引 (表の並び)
    pub by_site: BTreeMap<String, Vec<usize>>,
    /// 拠点の並び (取引の表で初めて出た順)
    pub site_order: Vec<String>,
    pub aliases: HashMap<String, BTreeSet<String>>,
    pub keys: Vec<(String, String)>,
    pub key_set: HashSet<(String, String)>,
    pub by_company: HashSet<String>,
    /// 会議番号 → それが出たメールの取引
    pub mail: HashMap<String, BTreeSet<String>>,
    /// 共有の部屋 (番号だけでは付けない) → 理由
    pub shared: BTreeMap<String, String>,
    pub id_topic_conflicts: RefCell<BTreeMap<String, Value>>,
    pub assignment_waiting: RefCell<BTreeMap<String, Value>>,
    /// 取引ごとの会社キー (pick で何度も使う)
    company_keys: Vec<(String, String)>,
}

static OFFICE_TAIL: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?:工場|営業所|支店|センター|デポ|本部|課)$"));
static INTERNAL_TOPIC: LazyLock<Regex> = LazyLock::new(|| rx(r"ロープレ|社内|練習"));

impl Resolver {
    pub fn new(deals: Vec<Deal>, mail: HashMap<String, BTreeSet<String>>) -> Self {
        let by_id: HashMap<String, usize> = deals
            .iter()
            .enumerate()
            .map(|(i, d)| (d.id.clone(), i))
            .collect();
        let keys: Vec<(String, String)> = deals.iter().map(|d| company(&d.name)).collect();
        let by_company: HashSet<String> = keys.iter().map(|k| k.0.clone()).collect();
        let key_set: HashSet<(String, String)> = keys.iter().cloned().collect();
        let mut sites: Vec<String> = deals
            .iter()
            .map(|d| {
                if d.kyoten_key.is_empty() {
                    name_key(&d.name)
                } else {
                    d.kyoten_key.clone()
                }
            })
            .collect();
        let mut aliases: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (i, d) in deals.iter().enumerate() {
            aliases
                .entry(sites[i].clone())
                .or_default()
                .insert(name_key(&d.name));
        }
        // 顧客番号・法人番号・事業所がそろって同じ取引の拠点を 1 つにまとめる (並びは Python と同じ)
        let mut identity: Vec<((String, String, String), BTreeSet<String>)> = Vec::new();
        let mut at: HashMap<(String, String, String), usize> = HashMap::new();
        for (i, d) in deals.iter().enumerate() {
            let (corp, code, office) = (d.corp().to_string(), d.code.clone(), keys[i].1.clone());
            if corp.is_empty() || code.is_empty() || office.is_empty() {
                continue;
            }
            let key = (corp, code, office);
            let j = *at.entry(key.clone()).or_insert_with(|| {
                identity.push((key, BTreeSet::new()));
                identity.len() - 1
            });
            identity[j].1.insert(sites[i].clone());
        }
        for (_, group) in &identity {
            let canonical = group.iter().next().cloned().expect("non-empty");
            let mut merged: BTreeSet<String> = BTreeSet::new();
            for s in group {
                if let Some(a) = aliases.get(s) {
                    merged.extend(a.iter().cloned());
                }
            }
            for s in sites.iter_mut() {
                if group.contains(s) {
                    *s = canonical.clone();
                }
            }
            aliases.entry(canonical).or_default().extend(merged);
        }
        let mut by_site: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut site_order: Vec<String> = Vec::new();
        for (i, s) in sites.iter().enumerate() {
            let e = by_site.entry(s.clone()).or_default();
            if e.is_empty() {
                site_order.push(s.clone());
            }
            e.push(i);
        }
        let site_of = deals
            .iter()
            .zip(&sites)
            .map(|(d, s)| (d.id.clone(), s.clone()))
            .collect();
        Self {
            company_keys: keys.clone(),
            deals,
            by_id,
            sites,
            site_of,
            by_site,
            site_order,
            aliases,
            keys,
            key_set,
            by_company,
            mail,
            shared: BTreeMap::new(),
            id_topic_conflicts: RefCell::new(BTreeMap::new()),
            assignment_waiting: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn deal(&self, id: &str) -> Option<&Deal> {
        self.by_id.get(id).map(|&i| &self.deals[i])
    }

    /// 会議番号から付ける (共有の部屋・複数の拠点なら付けない)
    pub fn assign(
        &self,
        mid: &str,
        uuid: &str,
        start_jst: &str,
        topic: &str,
        outside: bool,
    ) -> Option<Picked> {
        if self.shared.contains_key(mid) {
            return None;
        }
        let sites: BTreeSet<&str> = self
            .mail
            .get(mid)
            .into_iter()
            .flatten()
            .filter_map(|i| self.site_of.get(i).map(String::as_str))
            .collect();
        if sites.len() != 1 {
            return None;
        }
        let site = sites.into_iter().next().expect("one").to_string();
        self.pick(&site, uuid, start_jst, topic, mid, outside)
    }

    /// 1 つの拠点の、開催日に有効な契約を選ぶ (Python の `HistoryResolver.pick`)
    pub fn pick(
        &self,
        site: &str,
        uuid: &str,
        start_jst: &str,
        topic: &str,
        mid: &str,
        outside: bool,
    ) -> Option<Picked> {
        let pool: Vec<usize> = self.by_site.get(site).cloned().unwrap_or_default();
        let day = start_jst.get(..10).unwrap_or(start_jst);
        let mut active: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&i| self.deals[i].in_force(day) && !self.deals[i].not_target())
            .collect();
        let mut label = "契約期間内";
        if active.is_empty() && outside {
            let dated: Vec<usize> = pool
                .iter()
                .copied()
                .filter(|&i| {
                    let d = &self.deals[i];
                    !d.start.is_empty() && !d.end.is_empty() && !d.not_target()
                })
                .collect();
            if dated.is_empty() {
                return None;
            }
            let prior: Vec<usize> = dated
                .iter()
                .copied()
                .filter(|&i| self.deals[i].end10() < day)
                .collect();
            if !prior.is_empty() {
                let end = prior
                    .iter()
                    .map(|&i| self.deals[i].end10())
                    .max()
                    .expect("max");
                active = prior
                    .iter()
                    .copied()
                    .filter(|&i| self.deals[i].end10() == end)
                    .collect();
                let last = dated
                    .iter()
                    .map(|&i| self.deals[i].end10())
                    .max()
                    .expect("max");
                label = if day > last {
                    "満了後"
                } else {
                    "契約の間"
                };
            } else {
                let start = dated
                    .iter()
                    .map(|&i| self.deals[i].start10())
                    .min()
                    .expect("min");
                if day >= start {
                    return None;
                }
                active = dated
                    .iter()
                    .copied()
                    .filter(|&i| self.deals[i].start10() == start)
                    .collect();
                label = "契約前";
            }
        }
        if active.len() != 1 {
            if active.len() > 1 && !uuid.is_empty() {
                let mut cands: Vec<String> =
                    active.iter().map(|&i| self.deals[i].id.clone()).collect();
                cands.sort();
                self.assignment_waiting.borrow_mut().insert(
                    uuid.to_string(),
                    json!({"uuid": uuid, "meeting_id": mid, "start_jst": start_jst,
                           "candidate_deal_ids": cands,
                           "reason": "開催日に合う本契約が複数あり一意に決まらない"}),
                );
            }
            return None;
        }
        let selected = active[0];
        if !topic.is_empty() {
            let key = topic_name(topic);
            let (tc, office) = topic_company(topic);
            let aliases = self.aliases.get(site).cloned().unwrap_or_default();
            let mut same = aliases.contains(&key)
                || (!tc.is_empty() && aliases.contains(&format!("{tc}{office}")));
            let mut company_aliases: HashSet<String> = pool
                .iter()
                .map(|&i| self.company_keys[i].0.clone())
                .collect();
            let corp_ids: HashSet<&str> = pool
                .iter()
                .map(|&i| self.deals[i].corp())
                .filter(|s| !s.is_empty())
                .collect();
            let codes: HashSet<&str> = pool
                .iter()
                .map(|&i| self.deals[i].code.as_str())
                .filter(|s| !s.is_empty())
                .collect();
            for (i, d) in self.deals.iter().enumerate() {
                let c0 = &self.company_keys[i].0;
                if corp_ids.contains(d.corp())
                    && codes.contains(d.code.as_str())
                    && !ok(&OFFICE_WORD, c0)
                {
                    company_aliases.insert(c0.clone());
                }
            }
            if !tc.is_empty() && office.is_empty() {
                same |= company_aliases.contains(&tc)
                    || aliases
                        .iter()
                        .any(|a| a.starts_with(&tc) && ok(&OFFICE_TAIL, &a[tc.len()..]));
            }
            let internal = ok(&INTERNAL_TOPIC, topic);
            let known_other = !tc.is_empty()
                && (self.by_company.contains(&tc)
                    || (!office.is_empty() && self.key_set.contains(&(tc, office))));
            if internal || (!same && known_other) {
                self.id_topic_conflicts.borrow_mut().insert(
                    uuid.to_string(),
                    json!({"uuid": uuid, "candidate_deal_id": self.deals[selected].id,
                           "start_jst": start_jst, "meeting_id": mid,
                           "reason": if internal { "社内練習のため確認が必要" } else { "会議番号の候補と録画件名の会社・拠点が不一致" }}),
                );
                return None;
            }
        }
        Some(Picked {
            deal: selected,
            period: label,
        })
    }
}

// ------------------------------------------------------------------ 共有の部屋 (shared_room.py)

pub const SHARED_LABEL: &str = "共有の部屋・参加者で確認";
pub const TIME_LABEL: &str = "共有の部屋・案内の時刻で確認";
const TIME_BEFORE: i64 = 15;
const TIME_AFTER: i64 = 30;
const NAME_FLANK: usize = 4;
const MAX_SHEET_CANDIDATES: usize = 5;

const FREE_MAIL: [&str; 31] = [
    "gmail.com",
    "googlemail.com",
    "yahoo.co.jp",
    "yahoo.com",
    "ymail.ne.jp",
    "outlook.com",
    "outlook.jp",
    "hotmail.com",
    "hotmail.co.jp",
    "live.com",
    "live.jp",
    "msn.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "docomo.ne.jp",
    "ezweb.ne.jp",
    "au.com",
    "softbank.ne.jp",
    "i.softbank.jp",
    "ybb.ne.jp",
    "nifty.com",
    "biglobe.ne.jp",
    "ocn.ne.jp",
    "excite.co.jp",
    "aol.com",
    "protonmail.com",
    "zoho.com",
    "mail.com",
    "jcom.home.ne.jp",
    "plala.or.jp",
];
static BOT_NAME: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)notetaker|fireflies|otter\.ai|read\.ai|tl;dv|zoom\s*room"));
static HONORIFIC: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?:さん|様|さま|殿|氏|くん|君|ちゃん|先生|御中)$"));
static JUNK_SURNAME: LazyLock<Regex> =
    LazyLock::new(|| rx(r"会社|担当|営業|総務|人事|採用|管理|本社|支店|御中|不明|[0-9a-z]"));

pub fn email_domain(email: &str) -> String {
    let e = email.trim().to_lowercase();
    e.rsplit_once('@')
        .map(|(_, d)| d.to_string())
        .unwrap_or_default()
}

/// 社内のメールか。社内のドメインは環境変数で渡す (`CONSULTING_INTERNAL_DOMAINS`)
pub fn is_internal(email: &str, internal: &[String]) -> bool {
    let d = email_domain(email);
    !d.is_empty()
        && internal
            .iter()
            .any(|x| d == *x || d.ends_with(&format!(".{x}")))
}

fn free_mail(d: &str) -> bool {
    FREE_MAIL.contains(&d)
}

/// 担当者 (退職者を含む)
#[derive(Debug, Clone, Default)]
pub struct Owner {
    pub id: String,
    pub email: String,
    pub first: String,
    pub last: String,
    pub teams: Vec<String>,
}

/// 取引の担当者 (コンタクト)
#[derive(Debug, Clone, Default)]
pub struct Contact {
    pub first: String,
    pub last: String,
    pub email: String,
    pub company: String,
}

#[derive(Debug, Clone, Default)]
pub struct Profile {
    pub domains: BTreeSet<String>,
    pub surnames: BTreeSet<String>,
    pub companies: BTreeSet<String>,
}

/// 名字・ドメイン・会社名ごとに、それを持つ拠点
type UniqueSets = [HashMap<String, BTreeSet<String>>; 3];

/// 社員の名前と、拠点ごとの顧客の手がかり (Python の `shared_room.Directory`)
pub struct Directory {
    pub owner_by_email: HashMap<String, String>,
    staff_names: HashSet<String>,
    staff_given: HashSet<String>,
    pub contacts: HashMap<String, Vec<Contact>>,
    pub internal: Vec<String>,
    unique: RefCell<Option<UniqueSets>>,
    profiles: RefCell<HashMap<(String, Vec<String>), Profile>>,
}

impl Directory {
    pub fn new(
        owners: &[Owner],
        contacts: HashMap<String, Vec<Contact>>,
        internal: Vec<String>,
    ) -> Self {
        let mut owner_by_email = HashMap::new();
        let mut staff_names = HashSet::new();
        let mut staff_given = HashSet::new();
        for o in owners {
            let e = o.email.to_lowercase();
            if !e.is_empty() {
                owner_by_email.insert(e, o.id.clone());
            }
            for n in [
                format!("{}{}", o.first, o.last),
                format!("{}{}", o.last, o.first),
            ] {
                let n = sr_norm(&n);
                if n.chars().count() >= 3 {
                    staff_names.insert(n);
                }
            }
            for p in [&o.first, &o.last] {
                let n = sr_norm(p);
                if n.chars().count() >= 2 {
                    staff_given.insert(n);
                }
            }
        }
        Self {
            owner_by_email,
            staff_names,
            staff_given,
            contacts,
            internal,
            unique: RefCell::new(None),
            profiles: RefCell::new(HashMap::new()),
        }
    }

    pub fn is_internal(&self, email: &str) -> bool {
        is_internal(email, &self.internal)
    }

    /// 同じ法人番号の拠点は 1 つの顧客
    pub fn customer(&self, r: &Resolver, site: &str) -> String {
        let nums: BTreeSet<&str> = r
            .by_site
            .get(site)
            .into_iter()
            .flatten()
            .map(|&i| r.deals[i].corp())
            .filter(|s| !s.is_empty())
            .collect();
        nums.into_iter()
            .next()
            .map(str::to_string)
            .unwrap_or_else(|| format!("site:{site}"))
    }

    /// 同じ法人の別の拠点で、その日に契約があるもの
    pub fn sister_sites_in_force(&self, r: &Resolver, site: &str, day: &str) -> Vec<String> {
        let me = self.customer(r, site);
        let mut out: Vec<String> = r
            .by_site
            .iter()
            .filter(|(st, ids)| {
                st.as_str() != site
                    && self.customer(r, st) == me
                    && ids.iter().any(|&i| r.deals[i].in_force(day))
            })
            .map(|(st, _)| st.clone())
            .collect();
        out.sort();
        out
    }

    pub fn profile(&self, r: &Resolver, site: &str, deal_ids: &[String]) -> Profile {
        let mut ids = deal_ids.to_vec();
        ids.sort();
        ids.dedup();
        let key = (site.to_string(), ids.clone());
        if let Some(p) = self.profiles.borrow().get(&key) {
            return p.clone();
        }
        let mut p = Profile::default();
        for did in &ids {
            if let Some(d) = r.deal(did) {
                for n in [&d.kyoten_name, &d.name, &d.display_name] {
                    let core = corp_core(n);
                    if core.chars().count() >= 3 && !generic(&core) {
                        p.companies.insert(core);
                    }
                }
            }
            for c in self.contacts.get(did).into_iter().flatten() {
                if self.is_internal(&c.email) {
                    continue;
                }
                let dom = email_domain(&c.email);
                if !dom.is_empty() && !free_mail(&dom) {
                    p.domains.insert(dom);
                }
                let last = sr_norm(&c.last);
                if last.chars().count() >= 2 && !ok(&JUNK_SURNAME, &last) {
                    p.surnames.insert(last);
                }
                let core = corp_core(&c.company);
                if core.chars().count() >= 3 && !generic(&core) {
                    p.companies.insert(core);
                }
            }
        }
        self.profiles.borrow_mut().insert(key, p.clone());
        p
    }

    /// その拠点だけが持つ手がかり (Python の `unique_profile`)
    pub fn unique_profile(&self, r: &Resolver, site: &str, deal_ids: &[String]) -> Profile {
        if self.unique.borrow().is_none() {
            let mut owners: [HashMap<String, BTreeSet<String>>; 3] = Default::default();
            let mut company_order: Vec<String> = Vec::new();
            for st in &r.site_order {
                let ids: Vec<String> = r.by_site[st]
                    .iter()
                    .map(|&i| r.deals[i].id.clone())
                    .collect();
                let cust = self.customer(r, st);
                let prof = self.profile(r, st, &ids);
                for (k, vals) in [&prof.domains, &prof.surnames, &prof.companies]
                    .into_iter()
                    .enumerate()
                {
                    for v in vals {
                        let e = owners[k].entry(v.clone()).or_default();
                        if k == 2 && e.is_empty() {
                            company_order.push(v.clone());
                        }
                        e.insert(cust.clone());
                    }
                }
            }
            for name in &company_order {
                for other in &company_order {
                    if name != other && other.contains(name.as_str()) {
                        let add = owners[2][other].clone();
                        owners[2].get_mut(name).expect("name").extend(add);
                    }
                }
            }
            *self.unique.borrow_mut() = Some(owners);
        }
        let prof = self.profile(r, site, deal_ids);
        let u = self.unique.borrow();
        let u = u.as_ref().expect("built");
        let keep = |k: usize, s: &BTreeSet<String>| -> BTreeSet<String> {
            s.iter()
                .filter(|v| u[k].get(*v).is_some_and(|c| c.len() == 1))
                .cloned()
                .collect()
        };
        Profile {
            domains: keep(0, &prof.domains),
            surnames: keep(1, &prof.surnames),
            companies: keep(2, &prof.companies),
        }
    }

    pub fn is_staff_name(&self, name: &str) -> bool {
        let n = HONORIFIC.replace(&sr_norm(name), "").into_owned();
        if n.is_empty() {
            return false;
        }
        self.staff_given.contains(&n) || self.staff_names.iter().any(|s| n.contains(s.as_str()))
    }
}

/// 会議の参加者 (名前とサインインのメール)
#[derive(Debug, Clone, Default)]
pub struct Part {
    pub name: String,
    pub email: String,
}

/// 顧客側の参加者 (ボット・社員・空の名前を除く) と、社員がいたか
pub fn external_participants(parts: &[Part], dir: &Directory) -> (Vec<Part>, bool) {
    let mut ext = Vec::new();
    let mut internal = false;
    for p in parts {
        if dir.is_internal(&p.email) || (!p.name.is_empty() && dir.is_staff_name(&p.name)) {
            internal = true;
            continue;
        }
        if ok(&BOT_NAME, &p.name) || (p.name.trim().is_empty() && p.email.is_empty()) {
            continue;
        }
        ext.push(p.clone());
    }
    (ext, internal)
}

/// 1 つの候補への (A: ドメイン, B: 名字・会社名) の当たり
pub fn match_site(
    prof: &Profile,
    ext: &[Part],
    unique_surnames: &HashSet<String>,
    dir: &Directory,
) -> (Vec<String>, Vec<String>) {
    let mut a: BTreeSet<String> = BTreeSet::new();
    let mut b: BTreeSet<String> = BTreeSet::new();
    for p in ext {
        let dom = email_domain(&p.email);
        if !dom.is_empty()
            && !free_mail(&dom)
            && !dir.is_internal(&p.email)
            && prof
                .domains
                .iter()
                .any(|x| dom == *x || dom.ends_with(&format!(".{x}")))
        {
            a.insert(dom.clone());
        }
        let n = sr_norm(&p.name);
        if n.is_empty() {
            continue;
        }
        let bare = HONORIFIC.replace(&n, "").into_owned();
        let bl = bare.chars().count();
        for s in &prof.surnames {
            let sl = s.chars().count();
            if unique_surnames.contains(s)
                && (bare == *s
                    || (bare.starts_with(s.as_str()) && bl - sl <= NAME_FLANK)
                    || (bare.ends_with(s.as_str()) && bl - sl <= NAME_FLANK))
            {
                b.insert(format!("名字:{s}"));
            }
        }
        for c in &prof.companies {
            if n.contains(c.as_str()) {
                b.insert(format!("会社:{c}"));
            }
        }
    }
    (a.into_iter().collect(), b.into_iter().collect())
}

/// 会議番号 → 共有の部屋の理由 (2 拠点以上のメールに出る・個人の部屋)
pub fn shared_numbers(r: &Resolver, pmis: &HashSet<String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (mid, ids) in &r.mail {
        let distinct: BTreeSet<&str> = ids
            .iter()
            .filter_map(|d| r.site_of.get(d).map(String::as_str))
            .collect();
        if distinct.len() >= 2 {
            out.insert(
                mid.clone(),
                format!("{}拠点のメールに出る会議番号", distinct.len()),
            );
        } else if pmis.contains(mid) {
            out.insert(mid.clone(), "開催者の個人ミーティングID".to_string());
        }
    }
    out
}

fn start_minutes(start_jst: &str) -> Option<i64> {
    static T: LazyLock<Regex> = LazyLock::new(|| rx(r"[T ](\d{2}):(\d{2})"));
    let c = T.captures(start_jst).ok().flatten()?;
    Some(c.get(1)?.as_str().parse::<i64>().ok()? * 60 + c.get(2)?.as_str().parse::<i64>().ok()?)
}

/// 共有の部屋の 1 回の判定
#[derive(Debug, Clone)]
pub struct Decision {
    pub uuid: String,
    pub meeting_id: String,
    pub start_jst: String,
    pub status: String,
    pub reason: String,
    pub site: String,
    pub basis: String,
    pub evidence: BTreeMap<String, (Vec<String>, Vec<String>, bool, bool)>,
    pub candidates: Vec<String>,
    pub deal: Option<Picked>,
}

impl Decision {
    pub fn new(uuid: &str, mid: &str, start: &str, status: &str, reason: &str) -> Self {
        Self {
            uuid: uuid.into(),
            meeting_id: mid.into(),
            start_jst: start.into(),
            status: status.into(),
            reason: reason.into(),
            site: String::new(),
            basis: String::new(),
            evidence: BTreeMap::new(),
            candidates: Vec::new(),
            deal: None,
        }
    }
}

/// 共有の部屋の 1 回を参加者で判定する (Python の `shared_room.decide`。時刻だけでは付けない・開催者の担当先も候補)
#[allow(clippy::too_many_arguments)]
pub fn decide(
    mid: &str,
    uuid: &str,
    start_jst: &str,
    parts: &[Part],
    r: &Resolver,
    dir: &Directory,
    mtg_dates: &HashMap<String, BTreeSet<String>>,
    times: &HashMap<String, BTreeSet<(String, i64)>>,
) -> Decision {
    let day = start_jst.get(..10).unwrap_or(start_jst);
    let (ext, _) = external_participants(parts, dir);
    let internal_emails: Vec<&str> = parts
        .iter()
        .map(|p| p.email.as_str())
        .filter(|e| dir.is_internal(e))
        .collect();
    if ext.is_empty() {
        return Decision::new(uuid, mid, start_jst, "internal_only", "社内の参加者のみ");
    }
    // 候補の拠点: 番号が出たメールの拠点 + 社内の参加者が担当で、その日に契約がある拠点
    let mut cands: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let site_ids = |s: &str| -> Vec<String> {
        r.by_site
            .get(s)
            .into_iter()
            .flatten()
            .map(|&i| r.deals[i].id.clone())
            .collect()
    };
    for did in r.mail.get(mid).into_iter().flatten() {
        if let Some(s) = r.site_of.get(did) {
            cands.insert(s.clone(), site_ids(s));
        }
    }
    let owners: HashSet<&String> = internal_emails
        .iter()
        .filter_map(|e| dir.owner_by_email.get(&e.to_lowercase()))
        .collect();
    if !owners.is_empty() {
        for (i, d) in r.deals.iter().enumerate() {
            if owners.contains(&d.owner) && d.in_force(day) {
                let s = &r.sites[i];
                cands.insert(s.clone(), site_ids(s));
            }
        }
    }
    if cands.is_empty() {
        return Decision::new(uuid, mid, start_jst, "no_evidence", "候補の取引がない");
    }
    let profiles: BTreeMap<&String, Profile> = cands
        .iter()
        .map(|(s, ids)| (s, dir.unique_profile(r, s, ids)))
        .collect();
    let mut counts: HashMap<&String, usize> = HashMap::new();
    for p in profiles.values() {
        for s in &p.surnames {
            *counts.entry(s).or_default() += 1;
        }
    }
    let unique: HashSet<String> = counts
        .into_iter()
        .filter(|(_, n)| *n == 1)
        .map(|(s, _)| s.clone())
        .collect();
    let start = start_minutes(start_jst);
    let mut d_fit: BTreeSet<String> = BTreeSet::new();
    let mut d_any: BTreeSet<String> = BTreeSet::new();
    if let Some(st) = start {
        for (site, ids) in &cands {
            for did in ids {
                for (d, t) in times.get(did).into_iter().flatten() {
                    if d != day {
                        continue;
                    }
                    d_any.insert(site.clone());
                    if (-TIME_BEFORE..=TIME_AFTER).contains(&(st - t)) {
                        d_fit.insert(site.clone());
                    }
                }
            }
        }
    }
    let mut out = Decision::new(uuid, mid, start_jst, "", "");
    let mut hits: Vec<String> = Vec::new();
    for (site, prof) in &profiles {
        let (a, b) = match_site(prof, &ext, &unique, dir);
        let c = cands[*site]
            .iter()
            .any(|did| mtg_dates.get(did).is_some_and(|s| s.contains(day)));
        if !a.is_empty() || !b.is_empty() || c || d_fit.contains(*site) {
            out.evidence.insert(
                (*site).clone(),
                (a.clone(), b.clone(), c, d_fit.contains(*site)),
            );
        }
        if !a.is_empty() || !b.is_empty() {
            hits.push((*site).clone());
        }
    }
    out.candidates = cands.keys().cloned().collect();
    let set = |mut o: Decision, status: &str, reason: &str| {
        o.status = status.into();
        o.reason = reason.into();
        o
    };
    if hits.len() == 1 {
        let site = hits[0].clone();
        if !dir.sister_sites_in_force(r, &site, day).is_empty() {
            return set(
                out,
                "waiting",
                "同じ法人の別拠点にも契約があり拠点を決められない",
            );
        }
        out.site = site;
        return set(out, "candidate", "");
    }
    if hits.len() > 1 {
        return set(out, "waiting", "参加者の根拠が複数の拠点に当たる");
    }
    if d_fit.len() > 1 {
        return set(out, "waiting", "案内の時刻が複数の拠点に当たる");
    }
    if d_fit.len() == 1 {
        let site = d_fit.iter().next().expect("one").clone();
        let busy =
            out.evidence.iter().any(|(s, e)| *s != site && e.2) || d_any.iter().any(|s| *s != site);
        if !busy {
            return set(
                out,
                "waiting",
                "案内の時刻だけが一つの拠点に合う（時刻だけでは付けない）",
            );
        }
        return set(
            out,
            "waiting",
            "案内の時刻は一つの拠点だが、他の候補にも同じ日の予定がある",
        );
    }
    if out.evidence.values().any(|e| e.2) {
        return set(out, "waiting", "日付だけが一致し参加者の根拠がない");
    }
    out.evidence.clear();
    set(out, "no_evidence", "参加者の根拠がない")
}

/// 1 拠点に当たった判定を、その日の契約に付ける (決まらなければ待ち)
pub fn settle(d: &mut Decision, r: &Resolver) {
    if d.status != "candidate" {
        return;
    }
    match r.pick(&d.site, &d.uuid, &d.start_jst, "", &d.meeting_id, false) {
        Some(p) => {
            d.status = "linked".into();
            d.deal = Some(p);
        }
        None => {
            d.status = "waiting".into();
            d.reason = "参加者の根拠は一つの拠点だが、その日の本契約を一つに決められない".into();
        }
    }
}

/// 待ちの一覧の 1 行 (Python の `shared_room.waiting_row`)。候補が多すぎる判定は出さない
pub fn waiting_row(d: &Decision, r: &Resolver) -> Option<Value> {
    if d.status != "waiting" || d.evidence.len() > MAX_SHEET_CANDIDATES {
        return None;
    }
    let day = d.start_jst.get(..10).unwrap_or(&d.start_jst);
    let mut ids: Vec<String> = Vec::new();
    for site in d.evidence.keys() {
        let pool: Vec<usize> = r.by_site.get(site).cloned().unwrap_or_default();
        let active: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&i| r.deals[i].in_force(day))
            .collect();
        let use_ = if active.is_empty() { pool } else { active };
        ids.extend(use_.iter().map(|&i| r.deals[i].id.clone()));
    }
    let ev: Vec<String> = d
        .evidence
        .iter()
        .map(|(site, (a, b, c, dd))| {
            let mut got: Vec<String> = a
                .iter()
                .map(|x| format!("A:{x}"))
                .chain(b.iter().map(|x| format!("B:{x}")))
                .collect();
            if *c {
                got.push("C:日付一致".into());
            }
            if *dd {
                got.push("D:案内の時刻".into());
            }
            format!("{site}({})", got.join(" "))
        })
        .collect();
    Some(json!({
        "録画UUID": d.uuid, "録画": "", "開催日": day, "件名": "", "ホスト氏名": "",
        "候補の取引": ids.join(","),
        "理由": format!("共有の部屋: {} {}", d.reason, ev.join(" / ")),
    }))
}

/// 拠点の取引 ID (表の並び)
pub fn ids_of_site(r: &Resolver, site: &str) -> Vec<String> {
    r.by_site
        .get(site)
        .into_iter()
        .flatten()
        .map(|&i| r.deals[i].id.clone())
        .collect()
}

/// 付帯の取引か (求人追加など)
pub fn ancillary_name(name: &str) -> bool {
    is_ancillary(name)
}
