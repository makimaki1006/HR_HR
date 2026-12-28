//! 録画を納品管理の取引に結び付ける (Python の `consulting_mtg/link_zero.run`)。
//!
//! 夜の更新と同じ順: 件名・案内メールの会議番号・過去の同じ会議番号で選ぶ → 以前と違う取引は確認へ →
//! 夜の会社名の読み取り (`link_signals.json`) → 取引の選択 (`deal_choices.json`) → 担当者が手で選んだ取引
//! (HubSpot の `mtg_manual_links`、読むだけ) → 前回までの結び付けを保つ → 失敗の続いた晩数を添える。
//!
//! Python と違うところ:
//! - 会社名の読み取りと取引の選択の結果は、作った決まりの印 (`policy_sha256`) が合うものだけ使う。
//!   印を作る指示文は公開しないので、合う印は環境変数で渡す (`CONSULTING_LINK_SIGNALS_STAMP`・
//!   `CONSULTING_DEAL_CHOICE_STAMP`)。未設定ならその段は使わない。
//! - 自動の当て方 (`apply_automatic_links.apply`) は夜の更新では元の資料が無く動かないので移さない。
//! - 候補の取引の並びは取引の表の順 (Python は集合の順で、毎回変わる)。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};

use super::super::mail::names::{
    company, company_from_topic, corp_alias, is_ancillary, split_office, strip_contract,
    topic_company,
};
use super::super::mail::text::nfkc;
use super::ledger::TOPIC_PREFIX;

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

static MISSING_BRACKET: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)^\s*(?:初回|定期)(?:MTG|ミーティング|お打ち合わせ)[^】]*】"));
static LEGAL3: LazyLock<Regex> = LazyLock::new(|| rx(r"株式会社|有限会社|合同会社"));

pub const WAIT_COLS: [&str; 7] = [
    "録画UUID",
    "録画",
    "開催日",
    "件名",
    "ホスト氏名",
    "候補の取引",
    "理由",
];

pub fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.into(),
        _ => String::new(),
    }
}

fn head10(x: &str) -> String {
    x.chars().take(10).collect()
}

/// 9〜11 桁の数字だけ (Python の `meeting_id`)
pub fn meeting_id(v: &str) -> String {
    let v = v.trim();
    if v.chars().all(|c| c.is_ascii_digit()) && (9..=11).contains(&v.len()) {
        v.to_string()
    } else {
        String::new()
    }
}

// ------------------------------------------------------------------ 名前のキー

/// 「紹介」は後ろに区切りがあるときだけ外す (「紹介料＿」は外さない)
pub(super) static DL_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"^(?:(?:サブスク新規|サブスク継続[①-⑨0-9]*|分括払|分割[①-⑨0-9]*|【[^】]*】|新規|継続)[_＿]*|紹介\s*[0-9]*\s*[_＿]+)",
    )
});
pub(super) static DL_CORP: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"株式会社|㈱|\(株\)|有限会社|㈲|\(有\)|合同会社|合資会社|一般社団法人|一般財団法人|公益社団法人|公益財団法人|医療法人社団|医療法人|社会福祉法人|学校法人|宗教法人|特定非営利活動法人|NPO法人|協同組合|事業協同組合|農業協同組合|生活協同組合",
    )
});
pub(super) static DL_NOISE: LazyLock<Regex> =
    LazyLock::new(|| rx(r#"[\s　_＿\-–—・,、。．.()（）\[\]【】「」『』:：/／\\|＋+*※〜~'"]"#));
static LOCATION_TAIL: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"(第[一二三四五六七八九十0-9]*)?(工場|営業所|支店|支社|センター|本社|本店|事業所|出張所|倉庫|事業部|営業部|支所)$",
    )
});

/// Python の `deal_link.key_of`
pub(super) fn dl_key_of(name: &str) -> String {
    let t = DL_PREFIX.replace(&nfkc(name), "").into_owned();
    let t = DL_CORP.replace_all(&t, "").into_owned();
    DL_NOISE.replace_all(&t, "").to_lowercase()
}

/// Python の `deal_link.key_core`
pub(super) fn key_core(k: &str) -> String {
    let mut k = k.to_string();
    loop {
        let next = LOCATION_TAIL.replace(&k, "").into_owned();
        if next == k {
            return k;
        }
        k = next;
    }
}

/// 法人格まで落としたキー (Python の `relink_nouhin.loose_key`)
pub fn loose_key(name: &str) -> String {
    key_core(&dl_key_of(&strip_contract(name)))
}

/// 法人 + 事業所 (Python の `relink_nouhin.office_key`)
pub fn office_key(name: &str) -> String {
    let (c, o) = split_office(name);
    format!("{c}@{o}")
}

static NON_WORD: LazyLock<Regex> = LazyLock::new(|| rx(r"[^\w]"));
static LEGAL_TYPE: LazyLock<Regex> =
    LazyLock::new(|| rx(r"株式会社|有限会社|合同会社|社会福祉法人|医療法人|一般社団法人"));

/// Python の `automatic_linking.normalize`
fn normalize(v: &str) -> String {
    NON_WORD
        .replace_all(&nfkc(v).to_lowercase(), "")
        .replace('_', "")
}

/// Python の `automatic_linking.core`
fn core(v: &str) -> String {
    normalize(&loose_key(v))
}

/// Python の `automatic_linking.legal_type`
fn legal_type(v: &str) -> String {
    let t = corp_alias(&nfkc(v));
    LEGAL_TYPE
        .find(&t)
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

// ------------------------------------------------------------------ 取引と録画

/// 納品管理の取引 (取引の表の 1 行 + 担当コンサル)
#[derive(Debug, Clone)]
pub struct LDeal {
    pub id: String,
    pub name: String,
    pub start: String,
    pub end: String,
    /// 担当コンサル (`consultant`、無ければ空)
    pub owner: String,
    pub key: (String, String),
}

impl LDeal {
    pub fn new(id: String, name: String, start: String, end: String, owner: String) -> Self {
        let key = company(&name);
        Self {
            id,
            name,
            start,
            end,
            owner,
            key,
        }
    }

    pub(super) fn period(&self, day: &str) -> bool {
        let (a, b) = (head10(&self.start), head10(&self.end));
        !a.is_empty() && !b.is_empty() && a.as_str() <= day && day <= b.as_str()
    }
}

/// 台帳の録画 1 件のうち、結び付けに使う値
#[derive(Debug, Clone, Default)]
pub struct Meeting {
    pub uuid: String,
    pub meeting_id: String,
    pub topic: String,
    pub start_jst: String,
    pub host_email: String,
    pub host_name: String,
    pub share_url: String,
    /// 参加者のメール (空 = 社外)
    pub participant_emails: Vec<String>,
    pub participants_status: i64,
    pub host_owner_id: String,
}

impl Meeting {
    pub fn from_ledger(v: &Value) -> Self {
        Self {
            uuid: s(v, "uuid"),
            meeting_id: s(v, "meeting_id"),
            topic: s(v, "topic"),
            start_jst: s(v, "start_jst"),
            host_email: s(v, "host_email"),
            host_name: s(v, "host_name"),
            share_url: s(v, "share_url"),
            participant_emails: v
                .get("participants")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|p| s(p, "email"))
                .collect(),
            participants_status: v
                .get("participants_status")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            host_owner_id: String::new(),
        }
    }

    fn day(&self) -> String {
        head10(&self.start_jst)
    }
}

struct Hist {
    meeting_id: String,
    host_email: String,
    start_jst: String,
    uuid: String,
    deal_id: String,
}

/// 結び付けの選び方 (Python の `link_zero.Resolver`)
pub struct Resolver {
    pub deals: Vec<LDeal>,
    pub pos: HashMap<String, usize>,
    by_company: HashSet<String>,
    by_loose: HashMap<String, Vec<usize>>,
    /// 会議番号 → 案内メールの取引 (納品管理以外も含む)
    pub mail: HashMap<String, BTreeSet<String>>,
    history: Vec<Hist>,
}

type Selection = (Option<usize>, String, Vec<usize>);

fn nearest_contract(deals: &[&LDeal], day: &str) -> Option<usize> {
    let d0 = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    let when = |v: &str| chrono::NaiveDate::parse_from_str(&head10(v), "%Y-%m-%d").ok();
    let upcoming: Vec<(chrono::NaiveDate, usize)> = deals
        .iter()
        .enumerate()
        .filter_map(|(i, d)| {
            let t = when(&d.start)?;
            (d0 < t && t <= d0 + chrono::Duration::days(60)).then_some((t, i))
        })
        .collect();
    let first = upcoming.iter().map(|(t, _)| *t).min()?;
    let hit: Vec<usize> = upcoming
        .iter()
        .filter(|(t, _)| *t == first)
        .map(|(_, i)| *i)
        .collect();
    (hit.len() == 1).then(|| hit[0])
}

impl Resolver {
    pub fn new(deals: Vec<LDeal>, mail: HashMap<String, BTreeSet<String>>) -> Self {
        let mut pos = HashMap::new();
        let mut by_company = HashSet::new();
        let mut by_loose: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, d) in deals.iter().enumerate() {
            pos.insert(d.id.clone(), i);
            by_company.insert(d.key.0.clone());
            by_loose.entry(loose_key(&d.name)).or_default().push(i);
        }
        Self {
            deals,
            pos,
            by_company,
            by_loose,
            mail,
            history: Vec::new(),
        }
    }

    /// 取引の表の順に並べた取引 (納品管理のものだけ)
    fn indices<'a>(&self, ids: impl IntoIterator<Item = &'a String>) -> Vec<usize> {
        let mut v: Vec<usize> = ids
            .into_iter()
            .filter_map(|i| self.pos.get(i).copied())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    fn choose(&self, pool: Vec<usize>, m: &Meeting, reason: &str) -> Selection {
        if pool.is_empty() {
            return (
                None,
                format!("{reason}に一致する納品管理の案件がない"),
                vec![],
            );
        }
        let groups: BTreeSet<&(String, String)> =
            pool.iter().map(|&i| &self.deals[i].key).collect();
        if groups.len() != 1 {
            return (
                None,
                format!("{reason}が複数の会社・事業所を指すため確認が必要"),
                pool,
            );
        }
        let day = m.day();
        let active: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&i| self.deals[i].period(&day))
            .collect();
        let main: Vec<usize> = active
            .iter()
            .copied()
            .filter(|&i| !is_ancillary(&self.deals[i].name))
            .collect();
        let active = if main.is_empty() { active } else { main };
        if active.is_empty() {
            let nonanc: Vec<usize> = pool
                .iter()
                .copied()
                .filter(|&i| !is_ancillary(&self.deals[i].name))
                .collect();
            let base = if nonanc.is_empty() {
                pool.clone()
            } else {
                nonanc
            };
            let refs: Vec<&LDeal> = base.iter().map(|&i| &self.deals[i]).collect();
            if let Some(k) = nearest_contract(&refs, &day) {
                return (
                    Some(base[k]),
                    format!("{reason}と、開催日の後60日以内に始まる契約が一致"),
                    pool,
                );
            }
        }
        if active.len() > 1 {
            let latest = active
                .iter()
                .map(|&i| head10(&self.deals[i].start))
                .max()
                .unwrap_or_default();
            let mut newest: Vec<usize> = active
                .iter()
                .copied()
                .filter(|&i| head10(&self.deals[i].start) == latest)
                .collect();
            if newest.len() > 1 && !m.host_owner_id.is_empty() {
                let owned: Vec<usize> = newest
                    .iter()
                    .copied()
                    .filter(|&i| self.deals[i].owner == m.host_owner_id)
                    .collect();
                if !owned.is_empty() {
                    newest = owned;
                }
            }
            if newest.len() == 1 {
                return (
                    Some(newest[0]),
                    format!("{reason}と開催日の契約期間が一致 (有効な契約が複数あり、開始日が最も新しい契約)"),
                    pool,
                );
            }
        }
        if active.len() != 1 {
            return (
                None,
                format!("{reason}は一致したが、開催日に合う契約が一つに決まらない"),
                pool,
            );
        }
        (
            Some(active[0]),
            format!("{reason}と開催日の契約期間が一致"),
            pool,
        )
    }

    fn keys_of(&self, v: &[usize]) -> BTreeSet<&(String, String)> {
        v.iter().map(|&i| &self.deals[i].key).collect()
    }

    /// 過去に結び付いた会議を 1 件足す（同じ会議番号の次の会議を、同じ取引に当てるため）。
    /// 夜の更新は前回の `CS_MTG` から作る。MTG の前の知らせは `CS_MTG実施日_Zoom由来` から作る。
    pub fn push_history(
        &mut self,
        meeting_id: &str,
        host_email: &str,
        start_jst: &str,
        uuid: &str,
        deal_id: &str,
    ) {
        self.history.push(Hist {
            meeting_id: meeting_id.to_string(),
            host_email: host_email.to_string(),
            start_jst: start_jst.to_string(),
            uuid: uuid.to_string(),
            deal_id: deal_id.to_string(),
        });
    }

    /// 会議 1 件を取引に当てる。(選んだ取引の位置, 理由, 候補の位置)。`hint` は会社名の手がかり（無ければ空）。
    pub fn resolve(&self, m: &Meeting, hint: &str) -> (Option<usize>, String, Vec<usize>) {
        let mid = meeting_id(&m.meeting_id);
        let mut room_shared = false;
        if let Some(ids) = self
            .mail
            .get(&mid)
            .filter(|v| !mid.is_empty() && !v.is_empty())
        {
            let sel = self.choose(self.indices(ids), m, "案内メールのZoom会議ID");
            if sel.0.is_some() || self.keys_of(&sel.2).len() <= 1 {
                return sel;
            }
            room_shared = true;
        }
        let prior: BTreeSet<&String> = if mid.is_empty() {
            BTreeSet::new()
        } else {
            self.history
                .iter()
                .filter(|h| {
                    meeting_id(&h.meeting_id) == mid
                        && h.host_email == m.host_email
                        && h.start_jst < m.start_jst
                        && h.uuid != m.uuid
                        && !h.deal_id.is_empty()
                })
                .map(|h| &h.deal_id)
                .collect()
        };
        let (tc, office) = if !hint.is_empty() {
            company(hint)
        } else {
            topic_company(&m.topic)
        };
        if !prior.is_empty() && !room_shared {
            let keys: BTreeSet<&(String, String)> = prior
                .iter()
                .filter_map(|i| self.pos.get(*i))
                .map(|&i| &self.deals[i].key)
                .collect();
            let pool: Vec<usize> = (0..self.deals.len())
                .filter(|&i| keys.contains(&self.deals[i].key))
                .collect();
            let (selected, reason, candidates) = self.choose(pool, m, "過去の同じZoom会議");
            if let Some(sel) = selected {
                if !tc.is_empty()
                    && (self.by_company.contains(&tc) || LEGAL3.is_match(&tc))
                    && tc != self.deals[sel].key.0
                {
                    return (
                        None,
                        "過去のZoom会議と件名の会社が違うため確認が必要".into(),
                        candidates,
                    );
                }
            }
            if selected.is_some() || self.keys_of(&candidates).len() <= 1 {
                return (selected, reason, candidates);
            }
        }
        let mut pool: Vec<usize> = (0..self.deals.len())
            .filter(|&i| !tc.is_empty() && self.deals[i].key.0 == tc)
            .collect();
        if !office.is_empty() {
            pool.retain(|&i| self.deals[i].key.1 == office);
        }
        let day = m.day();
        let mut active: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&i| self.deals[i].period(&day))
            .collect();
        let mut why = if hint.is_empty() {
            "そろえた会社名・事業所".to_string()
        } else {
            "文字起こしの会社名・事業所".to_string()
        };
        if self.keys_of(&active).len() > 1 {
            let owned: Vec<usize> = active
                .iter()
                .copied()
                .filter(|&i| !m.host_owner_id.is_empty() && self.deals[i].owner == m.host_owner_id)
                .collect();
            if !owned.is_empty() {
                active = owned;
                why.push_str("・担当者");
            }
        }
        if pool.is_empty() {
            let base = if hint.is_empty() {
                company_from_topic(&m.topic)
            } else {
                hint.to_string()
            };
            let loose = loose_key(&base);
            let near = if loose.is_empty() {
                vec![]
            } else {
                self.by_loose.get(&loose).cloned().unwrap_or_default()
            };
            return (
                None,
                "会社名が一致する納品管理の案件が見つからない".into(),
                near,
            );
        }
        let pick = if active.is_empty() { pool } else { active };
        self.choose(pick, m, &why)
    }
}

// ------------------------------------------------------------------ 照合の 1 回目

/// 結び付けの行と、その行の確かめの印
#[derive(Debug, Clone)]
pub struct Row {
    /// シートの列の順の値 (Python の dict と同じ並び)
    pub cells: Map<String, Value>,
    pub uuid: String,
    pub confirmed: bool,
    /// 候補の取引 (取引の表の位置)
    pub candidates: Vec<usize>,
}

impl Row {
    fn reason(&self) -> String {
        s(&Value::Object(self.cells.clone()), "理由")
    }
    fn get(&self, k: &str) -> String {
        match self.cells.get(k) {
            Some(Value::String(x)) => x.clone(),
            _ => String::new(),
        }
    }
    fn set(&mut self, k: &str, v: impl Into<Value>) {
        self.cells.insert(k.to_string(), v.into());
    }
}

fn candidates_text(r: &Resolver, c: &[(String, String)]) -> String {
    let _ = r;
    let mut t = c
        .iter()
        .take(20)
        .map(|(i, n)| format!("{i}: {n}"))
        .collect::<Vec<_>>()
        .join(" / ");
    if c.len() > 20 {
        t.push_str(&format!(" / ほか{}件", c.len() - 20));
    }
    t
}

fn link_deal(row: &mut Row, d: &LDeal, certainty: &str, reason: String) {
    row.set("deal_id", d.id.clone());
    row.set("dealname", d.name.clone());
    row.set("顧客キー", office_key(&d.name));
    row.set("確度", certainty.to_string());
    row.set("理由", reason);
}

/// 照合 (Python の `reconcile`)。(結び付いた, 待ち)
fn reconcile(
    meetings: &[Meeting],
    r: &Resolver,
    hosts: &HashMap<String, String>,
    reviews: &Map<String, Value>,
) -> (Vec<Row>, Vec<Row>) {
    let (mut linked, mut waiting) = (Vec::new(), Vec::new());
    for m in meetings {
        let prefix = TOPIC_PREFIX.is_match(&m.topic);
        let potential = hosts.contains_key(&m.host_email.to_lowercase())
            && (m.participant_emails.iter().any(String::is_empty) || m.participants_status != 200);
        let mid = meeting_id(&m.meeting_id);
        let mailed = r.mail.get(&mid).is_some_and(|v| !v.is_empty());
        if !prefix && !potential && !mailed {
            continue;
        }
        let empty = Value::Object(Map::new());
        let review = reviews.get(&m.uuid).unwrap_or(&empty);
        let consulting = review.get("consulting").and_then(Value::as_bool);
        let rejected = consulting == Some(false);
        let quote = s(review, "quote");
        let mut hint = s(review, "company_hint");
        if !(consulting == Some(true) && quote.contains(&hint)) {
            hint.clear();
        }
        let mut office_hint = s(review, "office_hint");
        if !office_hint.is_empty() && !quote.contains(&office_hint) {
            office_hint.clear();
        }
        let evidence =
            if !hint.is_empty() && !office_hint.is_empty() && !hint.contains(&office_hint) {
                format!("{hint}＿{office_hint}")
            } else {
                hint.clone()
            };
        let (mut selected, mut reason, mut candidates) = r.resolve(m, &evidence);
        if selected.is_none()
            && !evidence.is_empty()
            && reason.starts_with("会社名が一致する納品管理の案件が見つからない")
        {
            (selected, reason, candidates) = r.resolve(m, "");
        }
        let proven = (reason.starts_with("案内メール") || reason.starts_with("過去の同じZoom"))
            && selected.is_some();
        if !prefix && !potential && !proven {
            continue;
        }
        if rejected && !prefix && !proven {
            if selected.is_none() {
                continue;
            }
            let cat = s(review, "category");
            reason = format!(
                "MiniMax は{}と判定したが、開催日に契約中の取引があるため確認が必要 / {reason}",
                if cat.is_empty() {
                    "営業・社内".to_string()
                } else {
                    cat
                }
            );
            selected = None;
        }
        let confirmed =
            prefix || MISSING_BRACKET.is_match(&m.topic) || consulting == Some(true) || proven;
        if !confirmed {
            selected = None;
            reason = format!("コンサルの打ち合わせか確認が必要 / {reason}");
        }
        let cands: Vec<(String, String)> = candidates
            .iter()
            .map(|&i| (r.deals[i].id.clone(), r.deals[i].name.clone()))
            .collect();
        let sel = selected.map(|i| &r.deals[i]);
        let mut c = Map::new();
        c.insert("録画UUID".into(), json!(m.uuid));
        c.insert("録画".into(), json!(m.share_url));
        c.insert("開催日".into(), json!(m.day()));
        c.insert("開催日時(JST)".into(), json!(m.start_jst));
        c.insert("件名".into(), json!(m.topic));
        c.insert("ホスト氏名".into(), json!(m.host_name));
        c.insert(
            "顧客キー".into(),
            json!(sel.map(|d| office_key(&d.name)).unwrap_or_default()),
        );
        c.insert(
            "deal_id".into(),
            json!(sel.map(|d| d.id.clone()).unwrap_or_default()),
        );
        c.insert(
            "dealname".into(),
            json!(sel.map(|d| d.name.clone()).unwrap_or_default()),
        );
        c.insert(
            "確度".into(),
            json!(if sel.is_some() { "高" } else { "要確認" }),
        );
        c.insert("理由".into(), json!(reason));
        c.insert("種別".into(), json!(s(review, "category")));
        c.insert("種別の理由".into(), json!(s(review, "reason")));
        c.insert("種別の根拠".into(), json!(quote));
        c.insert("候補の取引".into(), json!(candidates_text(r, &cands)));
        c.insert(
            "候補".into(),
            json!(cands
                .iter()
                .map(|(i, n)| json!({"deal_id": i, "dealname": n}))
                .collect::<Vec<_>>()),
        );
        let mut row = Row {
            cells: c,
            uuid: m.uuid.clone(),
            confirmed,
            candidates,
        };
        let cat = s(review, "category");
        if !cat.is_empty() {
            let mut t = format!("{} / {cat}: {}", row.reason(), s(review, "reason"));
            if !quote.is_empty() {
                t.push_str(&format!(" 根拠「{quote}」"));
            }
            row.set("理由", t);
        }
        if sel.is_some() {
            linked.push(row);
        } else {
            waiting.push(row);
        }
    }
    (linked, waiting)
}

// ------------------------------------------------------------------ 夜の会社名の読み取り

/// 会社名・事業所の読み取りの当て方のうち、夜の更新で使う 2 つ (Python の `automatic_linking.Index`)
struct Index<'a> {
    r: &'a Resolver,
    members: HashMap<String, Vec<usize>>,
    alias: HashMap<String, BTreeSet<String>>,
}

impl<'a> Index<'a> {
    fn new(r: &'a Resolver) -> Self {
        let mut members: HashMap<String, Vec<usize>> = HashMap::new();
        let mut alias: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (i, d) in r.deals.iter().enumerate() {
            let name = core(&company(&d.name).0);
            if name.chars().count() >= 3 {
                let g = format!("n:{name}");
                members.entry(g.clone()).or_default().push(i);
                alias.entry(name).or_default().insert(g);
            }
        }
        Self { r, members, alias }
    }

    fn entities<'v>(signal: &'v Value, kinds: &'v [&str]) -> impl Iterator<Item = &'v Value> + 'v {
        signal
            .get("entities")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(move |e| kinds.contains(&s(e, "kind").as_str()))
    }

    fn explicit(signal: &Value) -> BTreeSet<String> {
        Self::entities(signal, &["company"])
            .map(|e| legal_type(&s(e, "value")))
            .filter(|t| !t.is_empty())
            .collect()
    }

    fn company_hits(&self, signal: &Value) -> BTreeSet<String> {
        let explicit = Self::explicit(signal);
        if explicit.len() > 1 {
            return BTreeSet::new();
        }
        let required = explicit.into_iter().next().unwrap_or_default();
        let mut groups = BTreeSet::new();
        for e in Self::entities(signal, &["company"]) {
            for g in self.alias.get(&core(&s(e, "value"))).into_iter().flatten() {
                let ok = required.is_empty()
                    || self.members[g]
                        .iter()
                        .any(|&i| legal_type(&self.r.deals[i].name) == required);
                if ok {
                    groups.insert(g.clone());
                }
            }
        }
        groups
    }

    fn compatible(&self, i: usize, signal: &Value, m: &Meeting) -> bool {
        let explicit = Self::explicit(signal);
        let d = &self.r.deals[i];
        let target = legal_type(&d.name);
        if explicit.len() > 1
            || (!explicit.is_empty() && !target.is_empty() && !explicit.contains(&target))
        {
            return false;
        }
        let office = normalize(&company(&d.name).1);
        let full = normalize(&d.name);
        let mut values: Vec<String> = Self::entities(signal, &["office"])
            .map(|e| normalize(&s(e, "value")))
            .collect();
        let titled = topic_company(&m.topic).1;
        if !titled.is_empty() {
            values.push(normalize(&titled));
        }
        const GENERIC: [&str; 12] = [
            "営業所",
            "営業部",
            "支店",
            "支社",
            "事業所",
            "工場",
            "倉庫",
            "センター",
            "施設",
            "店舗",
            "会社",
            "エリア",
        ];
        for v in values {
            if v.chars().count() < 2 || GENERIC.contains(&v.as_str()) {
                continue;
            }
            if ["本社", "本店", "本部"].contains(&v.as_str()) {
                if !office.is_empty() || !["本社", "本店", "本部"].iter().any(|w| full.contains(w))
                {
                    return false;
                }
            } else {
                let base = if office.is_empty() { &full } else { &office };
                if !(base.contains(&v) || (!office.is_empty() && v.contains(&office))) {
                    return false;
                }
            }
        }
        true
    }

    fn active(&self, groups: &BTreeSet<String>, m: &Meeting) -> Vec<usize> {
        let day = m.day();
        let mut ids: Vec<usize> = groups
            .iter()
            .flat_map(|g| self.members.get(g).into_iter().flatten().copied())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let active: Vec<usize> = ids
            .into_iter()
            .filter(|&i| self.r.deals[i].period(&day))
            .collect();
        let main: Vec<usize> = active
            .iter()
            .copied()
            .filter(|&i| !is_ancillary(&self.r.deals[i].name))
            .collect();
        if main.is_empty() {
            active
        } else {
            main
        }
    }

    /// (company_owner, company_exact)
    fn predict(&self, m: &Meeting, signal: &Value) -> (String, String) {
        if s(signal, "status") != "done" {
            return (String::new(), String::new());
        }
        let groups = self.company_hits(signal);
        if groups.len() != 1 {
            return (String::new(), String::new());
        }
        let original = self.active(&groups, m);
        let active: Vec<usize> = original
            .iter()
            .copied()
            .filter(|&i| self.compatible(i, signal, m))
            .collect();
        let one = |v: &[usize]| {
            if v.len() == 1 {
                self.r.deals[v[0]].id.clone()
            } else {
                String::new()
            }
        };
        if original.len() != 1 {
            return (String::new(), String::new());
        }
        let owned: Vec<usize> = active
            .iter()
            .copied()
            .filter(|&i| !m.host_owner_id.is_empty() && self.r.deals[i].owner == m.host_owner_id)
            .collect();
        (one(&owned), one(&active))
    }
}

const RULE_OWNER: &str = "文字起こしの会社名・開催担当者と開催日の契約が一つに一致";
const RULE_EXACT: &str = "文字起こしの会社名と開催日の契約が一つに一致";

fn quoted(signal: &Value, kinds: &[&str]) -> String {
    let mut seen = Vec::<String>::new();
    for e in Index::entities(signal, kinds) {
        let q: String = s(e, "quote").chars().take(180).collect();
        if !seen.contains(&q) {
            seen.push(q);
        }
    }
    seen.join(" / ")
}

fn with_basis(reason: &str, q: &str) -> String {
    if q.is_empty() {
        reason.to_string()
    } else {
        format!(
            "{reason} 根拠「{}」",
            q.chars().take(360).collect::<String>()
        )
    }
}

/// 待ちの行を、夜の会社名の読み取りで結び付ける (Python の `apply_signals`)
fn apply_signals(
    r: &Resolver,
    meetings: &HashMap<String, &Meeting>,
    linked: &mut Vec<Row>,
    waiting: &mut Vec<Row>,
    previous: &HashMap<String, String>,
    signals: &Map<String, Value>,
    stamp: &str,
) -> usize {
    if signals.is_empty() || waiting.is_empty() || stamp.is_empty() {
        return 0;
    }
    let index = Index::new(r);
    let mut added = 0;
    let mut remaining = Vec::new();
    for mut row in std::mem::take(waiting) {
        let Some(m) = meetings.get(&row.uuid) else {
            remaining.push(row);
            continue;
        };
        let empty = Value::Null;
        let signal = signals.get(&row.uuid).unwrap_or(&empty);
        if !row.confirmed || s(signal, "status") != "done" || s(signal, "policy_sha256") != stamp {
            remaining.push(row);
            continue;
        }
        let (owner, exact) = index.predict(m, signal);
        let values: BTreeSet<&String> = [&owner, &exact]
            .into_iter()
            .filter(|v| !v.is_empty())
            .collect();
        let did = if values.len() == 1 {
            values.into_iter().next().cloned().unwrap_or_default()
        } else {
            String::new()
        };
        let before = previous.get(&row.uuid).cloned().unwrap_or_default();
        let Some(&i) = r.pos.get(&did) else {
            remaining.push(row);
            continue;
        };
        if !before.is_empty() && before != did {
            remaining.push(row);
            continue;
        }
        let (rule, text) = if owner == did {
            ("company_owner", RULE_OWNER)
        } else {
            ("company_exact", RULE_EXACT)
        };
        link_deal(
            &mut row,
            &r.deals[i],
            "高",
            with_basis(text, &quoted(signal, &["company", "office"])),
        );
        row.set("自動の根拠", json!([rule]));
        linked.push(row);
        added += 1;
    }
    *waiting = remaining;
    added
}

/// 待ちの行を、取引の選択 (choose_deal) で結び付ける (Python の `apply_choices`)
fn apply_choices(
    r: &Resolver,
    meetings: &HashMap<String, &Meeting>,
    linked: &mut Vec<Row>,
    waiting: &mut Vec<Row>,
    previous: &HashMap<String, String>,
    choices: &Map<String, Value>,
    stamp: &str,
) -> usize {
    if choices.is_empty() || waiting.is_empty() || stamp.is_empty() {
        return 0;
    }
    let mut added = 0;
    let mut remaining = Vec::new();
    for mut row in std::mem::take(waiting) {
        let empty = Value::Null;
        let choice = choices.get(&row.uuid).unwrap_or(&empty);
        let did = s(choice, "deal_id");
        let before = previous.get(&row.uuid).cloned().unwrap_or_default();
        let ok = meetings.get(&row.uuid).and_then(|m| {
            let i = *r.pos.get(&did)?;
            (row.confirmed
                && s(choice, "status") == "done"
                && s(choice, "policy_sha256") == stamp
                && r.deals[i].period(&m.day())
                && (before.is_empty() || before == did))
                .then_some(i)
        });
        let Some(i) = ok else {
            remaining.push(row);
            continue;
        };
        let quotes: Vec<String> = choice
            .get("quotes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|q| q.as_str().unwrap_or("").chars().take(180).collect())
            .collect();
        let votes = choice
            .get("votes")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let reason =
            format!("開催担当者の取引から文字起こしで選択（M3 {votes}回と M4 が同じ取引）");
        link_deal(
            &mut row,
            &r.deals[i],
            "中",
            with_basis(&reason, &quotes.join(" / ")),
        );
        row.set("自動の根拠", json!(["choose_deal"]));
        linked.push(row);
        added += 1;
    }
    *waiting = remaining;
    added
}

/// 担当者が手で選んだ取引 (Python の `manual_links.parse`)。録画UUID → (取引, 取引名, 日時, 人)
pub fn parse_manual(deals: &[Value]) -> BTreeMap<String, (String, String, String, String)> {
    static STAMP: LazyLock<Regex> = LazyLock::new(|| rx(r"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$"));
    let mut chosen: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();
    for d in deals {
        let props = d.get("properties").cloned().unwrap_or(Value::Null);
        let text = s(&props, "mtg_manual_links");
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let cells: Vec<&str> = line.split('\t').collect();
            let uuid = cells[0].trim().to_string();
            let stamp = cells.get(1).map(|x| x.trim()).unwrap_or("").to_string();
            if cells.len() < 3 || uuid.is_empty() || !STAMP.is_match(&stamp) {
                continue;
            }
            let id = s(d, "id");
            if id.is_empty() {
                continue;
            }
            let newer = chosen.get(&uuid).is_none_or(|c| stamp > c.2);
            if newer {
                chosen.insert(
                    uuid,
                    (
                        id,
                        s(&props, "dealname"),
                        stamp,
                        cells[2].trim().to_string(),
                    ),
                );
            }
        }
    }
    chosen
}

fn apply_manual(
    row: &mut Row,
    chosen: &BTreeMap<String, (String, String, String, String)>,
) -> bool {
    let Some((id, name, at, by)) = chosen.get(&row.uuid) else {
        return false;
    };
    row.set("deal_id", id.clone());
    row.set("dealname", name.clone());
    row.set("顧客キー", office_key(name));
    row.set("確度", "高");
    row.set("理由", format!("担当者が選んだ取引（{at} {by}）"));
    row.set("手の結び付け", true);
    row.cells.shift_remove("自動の根拠");
    true
}

/// 結び付けの入力
pub struct LinkInput<'a> {
    pub ledger: &'a [Value],
    pub deals: Vec<LDeal>,
    /// メールアドレス (小文字) → 担当コンサルの owner ID
    pub hosts: HashMap<String, String>,
    pub mail: HashMap<String, BTreeSet<String>>,
    /// 前回の CS_MTG の行 (録画UUID → 行)
    pub old_by: HashMap<String, BTreeMap<String, String>>,
    pub reviews: Map<String, Value>,
    pub signals: Map<String, Value>,
    pub choices: Map<String, Value>,
    pub signals_stamp: String,
    pub choices_stamp: String,
    /// 手で選んだ取引 (読めなければ None。手の結び付けなしで続ける)
    pub manual: Option<Vec<Value>>,
    /// 失敗の台帳 (`failures.json`)
    pub failures: Value,
    pub today: String,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct LinkReport {
    pub examined: usize,
    pub linked: usize,
    pub waiting: usize,
    pub moved_to_waiting: usize,
    pub from_signals: usize,
    pub from_choices: usize,
    pub manual_read: usize,
    pub manual_applied: usize,
    pub manual_error: bool,
    pub kept_previous: usize,
}

fn failed_nights(failures: &Value, uid: &str) -> i64 {
    ["classify", "identify", "choose", "zoom"]
        .iter()
        .filter_map(|st| failures.pointer(&format!("/{st}")).and_then(|v| v.get(uid)))
        .filter_map(|v| v.get("nights").and_then(Value::as_i64))
        .max()
        .unwrap_or(0)
}

/// 結び付け (Python の `link_zero.run`)。(結び付いた行, 待ちの行, 報告)
pub fn run(input: LinkInput<'_>) -> (Vec<Row>, Vec<Row>, LinkReport) {
    let mut rep = LinkReport::default();
    let mut meetings: Vec<Meeting> = input.ledger.iter().map(Meeting::from_ledger).collect();
    for m in &mut meetings {
        m.host_owner_id = input
            .hosts
            .get(&m.host_email.to_lowercase())
            .cloned()
            .unwrap_or_default();
    }
    let mut r = Resolver::new(input.deals, input.mail);
    r.history = meetings
        .iter()
        .filter_map(|m| {
            let o = input.old_by.get(&m.uuid)?;
            let did = o.get("deal_id").cloned().unwrap_or_default();
            (!did.is_empty() && o.get("確度").map(String::as_str) == Some("高")).then(|| Hist {
                meeting_id: m.meeting_id.clone(),
                host_email: m.host_email.clone(),
                start_jst: m.start_jst.clone(),
                uuid: m.uuid.clone(),
                deal_id: did,
            })
        })
        .collect();
    let selected: Vec<Meeting> = meetings
        .into_iter()
        .filter(|m| {
            let d = m.day();
            d.as_str() >= "1970-01-01" && d.as_str() <= input.today.as_str()
        })
        .collect();
    rep.examined = selected.len();
    let (mut linked, mut waiting) = reconcile(&selected, &r, &input.hosts, &input.reviews);

    let previous: HashMap<String, String> = input
        .old_by
        .iter()
        .map(|(u, row)| (u.clone(), row.get("deal_id").cloned().unwrap_or_default()))
        .collect();
    let mut keep = Vec::new();
    for mut item in linked {
        let prev = previous.get(&item.uuid).cloned().unwrap_or_default();
        let reason = item.reason();
        if !prev.is_empty()
            && prev != item.get("deal_id")
            && !(reason.starts_with("案内メール") || reason.starts_with("過去の同じZoom"))
        {
            item.set(
                "理由",
                format!("以前の案件と会社名からの候補が違うため確認が必要 / {reason}"),
            );
            item.set("deal_id", "");
            waiting.push(item);
            rep.moved_to_waiting += 1;
        } else {
            keep.push(item);
        }
    }
    linked = keep;

    let by_uuid: HashMap<String, &Meeting> = selected.iter().map(|m| (m.uuid.clone(), m)).collect();
    rep.from_signals = apply_signals(
        &r,
        &by_uuid,
        &mut linked,
        &mut waiting,
        &previous,
        &input.signals,
        &input.signals_stamp,
    );
    rep.from_choices = apply_choices(
        &r,
        &by_uuid,
        &mut linked,
        &mut waiting,
        &previous,
        &input.choices,
        &input.choices_stamp,
    );

    match &input.manual {
        Some(deals) => {
            let chosen = parse_manual(deals);
            rep.manual_read = chosen.len();
            let mut still = Vec::new();
            for mut row in std::mem::take(&mut waiting) {
                if apply_manual(&mut row, &chosen) {
                    linked.push(row);
                    rep.manual_applied += 1;
                } else {
                    still.push(row);
                }
            }
            waiting = still;
            for row in linked.iter_mut() {
                if row
                    .cells
                    .get("手の結び付け")
                    .is_some_and(|v| v.as_bool() == Some(true))
                {
                    continue;
                }
                if apply_manual(row, &chosen) {
                    rep.manual_applied += 1;
                }
            }
        }
        None => rep.manual_error = true,
    }

    let mut still = Vec::new();
    for mut row in std::mem::take(&mut waiting) {
        let prev = input.old_by.get(&row.uuid);
        let did = prev
            .and_then(|p| p.get("deal_id"))
            .cloned()
            .unwrap_or_default();
        let Some(&i) = r.pos.get(&did).filter(|_| !did.is_empty()) else {
            still.push(row);
            continue;
        };
        if row.reason().starts_with("以前の案件") {
            still.push(row);
            continue;
        }
        let certainty = prev
            .and_then(|p| p.get("確度"))
            .filter(|c| !c.is_empty())
            .cloned()
            .unwrap_or_else(|| "中".into());
        let reason = format!("前回までの結び付けを保持 / {}", row.reason());
        link_deal(&mut row, &r.deals[i], &certainty, reason);
        linked.push(row);
        rep.kept_previous += 1;
    }
    waiting = still;
    for row in waiting.iter_mut() {
        let n = failed_nights(&input.failures, &row.uuid);
        if n > 0 {
            let t = format!(
                "{} / 読み取り・判定に失敗（{n}晩続けて再試行中）",
                row.reason()
            );
            row.set("理由", t);
        }
    }
    rep.linked = linked.len();
    rep.waiting = waiting.len();
    (linked, waiting, rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(
            loose_key("継続_テスト運輸株式会社＿東京営業所"),
            "テスト運輸東京"
        );
        assert_eq!(dl_key_of("紹介②＿テスト運輸株式会社"), "テスト運輸");
        assert_eq!(dl_key_of("紹介料＿テスト運輸株式会社"), "紹介料テスト運輸");
        assert_eq!(meeting_id(" 1234567890 "), "1234567890");
        assert_eq!(meeting_id("12345"), "");
        assert_eq!(legal_type("㈱テスト"), "株式会社");
    }
}
