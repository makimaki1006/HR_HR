//! 過去の録画を借りる。商談メモと議事を、練習の取引の上でその場で作るため。
//!
//! 元の取引・元のメモ・状態シート・MTG の一覧には**何も書かない**。録画の番号で文字起こしを読むだけで、
//! 取引への結び付けの処理は通さない。元の顧客の情報を混ぜないために、次の 3 つで守る。
//!
//! 1. 読んだらすぐ置き換える ([`words`])。残すのは置き換えた文だけで、元の文は保存しない・画面にもログにも出さない
//! 2. 人が通して読み、OK を押した文だけを使う ([`approved`])。文や言葉を変えると OK は消える
//! 3. 外へ出す直前に、元の言葉が 1 つでもあれば止める ([`stop_if_borrowed`]。門が必ず呼ぶ)
//!
//! 保存先は監査 Turso の `flow_settings`。鍵は練習の取引ごとに、言葉 `practice_words:取引`・
//! 置き換えた文 `practice_text:取引:段`・作ったもの `practice_made:取引:段`。
//! 言葉は元の名前や電話そのままなので、残すのは場の間だけ。場が終わったら [`forget`] で文と一緒に消す
//! (取引を練習の一覧から外したときも消える)。文だけを消したとき ([`clear`]) は、止めに使うので残す。

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use super::config::PracticeEnv;
use super::gate::{Act, Stopped};
use super::words::{self, Word, CONTACT, HIDDEN, PLACE};
use crate::audit::{now_iso8601, AuditDb};
use crate::consulting_sync::ai::{CallOpts, MiniMax};
use crate::consulting_sync::mtg::minutes;
use crate::crm::talk_review::store::blocking;
use crate::deal_note::note::{self, Meta, NoteRow, Stage};
use crate::deal_note::zoom::{self, Zoom};
use crate::hubspot::{HubSpotClient, HubSpotError};

const WORDS: &str = "practice_words:";
const TEXT: &str = "practice_text:";
const MADE: &str = "practice_made:";
/// これより短い文字起こしは使わない
const MIN_CHARS: usize = 500;
/// 作っている途中のまま、これを過ぎたら止まったとみなす
const MAKE_LIMIT_MIN: i64 = 60;
const AI_TIMEOUT: Duration = Duration::from_secs(900);
/// 1 回の作成で AI を呼ぶ上限
const AI_CALLS: u64 = 12;

/// 録画を使う段
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "FlowPracticePart")]
pub enum Part {
    /// 商談
    Deal,
    /// 初回 MTG
    First,
    /// 定期 MTG
    Regular,
    /// 継続 MTG
    Renewal,
}

impl Part {
    pub const ALL: [Part; 4] = [Part::Deal, Part::First, Part::Regular, Part::Renewal];

    fn key(self) -> &'static str {
        match self {
            Part::Deal => "deal",
            Part::First => "first",
            Part::Regular => "regular",
            Part::Renewal => "renewal",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Part::Deal => "商談",
            Part::First => "初回 MTG",
            Part::Regular => "定期 MTG",
            Part::Renewal => "継続 MTG",
        }
    }
}

/// 段ごとの録画と、練習での日時
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rec {
    pub uuid: String,
    /// 練習での始まり (日本時間 `YYYY-MM-DDTHH:MM`)。元の日時は使わない
    pub starts_at: String,
}

/// 練習の取引 1 件が借りている録画と、元の言葉
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Borrow {
    /// 元の取引の番号
    pub source_deal: String,
    /// 練習の会社の名前
    pub company: String,
    pub recs: BTreeMap<Part, Rec>,
    pub words: Vec<Word>,
    /// 機械では探せない言葉 (短すぎるなど) と出どころ。人が見る
    #[serde(default)]
    pub short: Vec<String>,
    /// 集めるときに読めなかったもの
    #[serde(default)]
    pub notes: Vec<String>,
}

/// 置き換えた文字起こし
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Masked {
    pub text: String,
    pub minutes: i64,
    /// 話し手の名前 (置き換えた後) と、弊社の人か
    pub people: Vec<(String, bool)>,
    pub read_at: String,
    /// OK を押した人・時刻と、そのときの文の要約値。空なら OK していない
    #[serde(default)]
    pub ok_by: String,
    #[serde(default)]
    pub ok_at: String,
    #[serde(default)]
    pub ok_hash: String,
}

impl Masked {
    pub fn is_ok(&self) -> bool {
        !self.ok_hash.is_empty() && self.ok_hash == hash(&self.text)
    }
    fn clear_ok(&mut self) {
        (self.ok_by, self.ok_at, self.ok_hash) = Default::default();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "FlowPracticeMakeState")]
pub enum MakeState {
    Making,
    Done,
    Failed,
}

/// 文字起こしから作ったもの
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Made {
    pub state: MakeState,
    pub at: String,
    /// 作るのに使った文の要約値
    pub text_hash: String,
    #[serde(default)]
    pub error: String,
    /// 商談メモ (HubSpot に書く形)。商談の段だけ
    #[serde(default)]
    pub html: String,
    /// 画面に出す行
    #[serde(default)]
    pub lines: Vec<String>,
}

impl Made {
    fn remains(&self, list: &[Word]) -> bool {
        words::remains(&self.html, list) || self.lines.iter().any(|l| words::remains(l, list))
    }
}

pub fn hash(text: &str) -> String {
    let d = Sha256::digest(text.as_bytes());
    d.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// 保存
// ---------------------------------------------------------------------------

/// 読んでから書くまでの間に、別の保存を挟まない
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn read<T: serde::de::DeserializeOwned>(
    audit: &AuditDb,
    key: String,
) -> Result<Option<T>, String> {
    let rows = blocking(audit, move |t| {
        t.query("SELECT value FROM flow_settings WHERE key = ?1", &[&key])
    })
    .await?;
    match rows.first() {
        None => Ok(None),
        Some(r) => r
            .get("value")
            .and_then(Value::as_str)
            .and_then(|v| serde_json::from_str(v).ok())
            .map(Some)
            .ok_or_else(|| "練習の録画の記録の形が違います".into()),
    }
}

async fn write<T: Serialize>(audit: &AuditDb, key: String, v: &T, by: &str) -> Result<(), String> {
    let (value, by) = (
        serde_json::to_string(v).map_err(|e| e.to_string())?,
        by.to_string(),
    );
    blocking(audit, move |t| {
        t.execute(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            &[&key, &value, &by, &now_iso8601()],
        )
    })
    .await
}

fn text_key(deal: &str, part: Part) -> String {
    format!("{TEXT}{deal}:{}", part.key())
}
fn made_key(deal: &str, part: Part) -> String {
    format!("{MADE}{deal}:{}", part.key())
}

pub async fn load(audit: &AuditDb, deal: &str) -> Result<Option<Borrow>, String> {
    read(audit, format!("{WORDS}{deal}")).await
}
pub async fn load_text(audit: &AuditDb, deal: &str, part: Part) -> Result<Option<Masked>, String> {
    read(audit, text_key(deal, part)).await
}
pub async fn load_made(audit: &AuditDb, deal: &str, part: Part) -> Result<Option<Made>, String> {
    let mut m: Option<Made> = read(audit, made_key(deal, part)).await?;
    if let Some(m) = m.as_mut().filter(|m| m.state == MakeState::Making) {
        let old = DateTime::parse_from_rfc3339(&m.at).map_or(true, |at| {
            (Utc::now() - at.to_utc()).num_minutes() >= MAKE_LIMIT_MIN
        });
        if old {
            m.state = MakeState::Failed;
            m.error = "作っている途中で止まりました。もう一度押してください".into();
        }
    }
    Ok(m)
}

/// 置き換えた文と、作ったものを消す。言葉は残す
pub async fn clear(audit: &AuditDb, deal: &str) -> Result<(), String> {
    let _g = LOCK.lock().await;
    drop_texts(audit, deal).await
}

/// 借りたものを全部消す (置き換えた文・作ったもの・言葉の一覧)。1 文で消すので、文だけが残ることは無い
pub async fn forget(audit: &AuditDb, deal: &str) -> Result<(), String> {
    let _g = LOCK.lock().await;
    let (w, t1, m) = (
        format!("{WORDS}{deal}"),
        format!("{TEXT}{deal}:"),
        format!("{MADE}{deal}:"),
    );
    blocking(audit, move |t| {
        t.execute(
            "DELETE FROM flow_settings WHERE key = ?1 OR substr(key, 1, length(?2)) = ?2 \
             OR substr(key, 1, length(?3)) = ?3",
            &[&w, &t1, &m],
        )
    })
    .await
}

/// 借りたものが残っている取引の番号。練習の一覧に無いものも入る
pub async fn left(audit: &AuditDb) -> Result<Vec<String>, String> {
    let rows = blocking(audit, |t| {
        t.query(
            "SELECT key FROM flow_settings WHERE substr(key, 1, 9) = ?1",
            &[&"practice_"],
        )
    })
    .await?;
    let deals: BTreeSet<String> = rows
        .iter()
        .filter_map(|r| r.get("key").and_then(Value::as_str))
        .filter_map(|k| {
            let rest = [WORDS, TEXT, MADE].iter().find_map(|p| k.strip_prefix(p))?;
            rest.split(':').next().map(str::to_string)
        })
        .collect();
    Ok(deals.into_iter().collect())
}

async fn drop_texts(audit: &AuditDb, deal: &str) -> Result<(), String> {
    for part in Part::ALL {
        drop_keys(audit, text_key(deal, part), made_key(deal, part)).await?;
    }
    Ok(())
}

async fn drop_keys(audit: &AuditDb, a: String, b: String) -> Result<(), String> {
    blocking(audit, move |t| {
        t.execute("DELETE FROM flow_settings WHERE key IN (?1, ?2)", &[&a, &b])
    })
    .await
}

/// 新しい言葉の一覧を、もう置き換えた文と作ったものに効かせる。文が変われば OK を消す。
/// 作ったものは、`all` なら全部、そうでなければ元の言葉が残っているものだけを消す
async fn apply_words(
    audit: &AuditDb,
    deal: &str,
    list: &[Word],
    all: bool,
    by: &str,
) -> Result<(), String> {
    for part in Part::ALL {
        let key = made_key(deal, part);
        let bad = all || (read::<Made>(audit, key.clone()).await?).is_some_and(|m| m.remains(list));
        if bad {
            drop_keys(audit, key.clone(), key).await?;
        }
        if let Some(mut m) = load_text(audit, deal, part).await? {
            let new = words::replace(&m.text, list);
            if new != m.text {
                m.text = new;
                m.clear_ok();
                write(audit, text_key(deal, part), &m, by).await?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 守り 3: 外へ出す直前の止め
// ---------------------------------------------------------------------------

/// どの練習の取引が借りたものでも、全部
async fn all_borrows(audit: &AuditDb) -> Result<Vec<Borrow>, String> {
    let rows = blocking(audit, |t| {
        t.query(
            "SELECT value FROM flow_settings WHERE substr(key, 1, ?1) = ?2",
            &[&(WORDS.len() as i64), &WORDS],
        )
    })
    .await?;
    rows.iter()
        .map(|r| {
            (r.get("value").and_then(Value::as_str))
                .and_then(|v| serde_json::from_str(v).ok())
                .ok_or_else(|| "元の顧客の言葉の一覧の形が違います".to_string())
        })
        .collect()
}

/// 動作の文に元の言葉が残っているか、元の取引を触ろうとしていれば止める。**読めないときも止める**。
/// 言葉は、どの練習の取引が借りたものでも全部見る
pub async fn stop_if_borrowed(audit: &AuditDb, deal: &str, act: &Act) -> Result<(), Stopped> {
    let all = (all_borrows(audit).await)
        .map_err(|_| Stopped::from("元の顧客の言葉の一覧を読めないため、止めました"))?;
    for b in &all {
        if b.source_deal == deal {
            return Err("録画を借りた元の取引です。動かせません".into());
        }
        if act.texts().iter().any(|t| words::remains(t, &b.words)) {
            return Err("元の顧客の言葉が残っています。送っていません".into());
        }
    }
    Ok(())
}

/// 断った動作を記録に残すときの文。元の言葉は置き換える。確かめられなければ、中身を残さない
pub async fn safe_for_log(audit: &AuditDb, text: &str) -> String {
    const GONE: &str = "（元の顧客の言葉があるため、内容は残していません）";
    let Ok(all) = all_borrows(audit).await else {
        return GONE.into();
    };
    let mut out = text.to_string();
    for b in &all {
        out = words::replace(&out, &b.words);
    }
    if all.iter().any(|b| words::remains(&out, &b.words)) {
        return GONE.into();
    }
    out
}

// ---------------------------------------------------------------------------
// 言葉を集める (読むだけ)
// ---------------------------------------------------------------------------

/// 元の取引の項目のうち、人の番号が入るもの
const DEAL_PEOPLE: &[&str] = &[
    "hubspot_owner_id",
    "consultant",
    "aposyutokusya",
    "bpo_26",
    "fstantousha",
    "istantousha",
];
/// 元の取引の項目のうち、会社・人・連絡先・住所がそのまま入るもの
const DEAL_COMPANY: &[&str] = &["company_name", "company_name_kana"];
/// 人の名前。同じ人を指す項目ごとに 1 組 (組の中は同じ「お客様〇」に替える)。先頭の組は担当者
const DEAL_NAMES: &[(&str, &[&str])] = &[
    (
        "取引の担当者名",
        &[
            "tanntousya",
            "bpo_21",
            "bpo_22",
            "name_of_person_in_charge",
            "hurigana_",
            "bpo_48",
            "jizenanketo_tantou_namae",
        ],
    ),
    ("取引の決裁者名", &["kessaishamei"]),
    (
        "取引の代表者名",
        &["daihyou", "representative_name", "representative_name_kana"],
    ),
    ("取引の本社担当者名", &["honsya"]),
];
const DEAL_OFFICES: &[&str] = &[
    "office_name",
    "name_sub",
    "jizenanketo_kyoten",
    "shokaianketo_kyoten",
];
const DEAL_MAILS: &[&str] = &[
    "risuto_adoresu",
    "ai__",
    "invoice_mail_address_1",
    "invoice_mail_address_2",
    "invoice_mail_address_3",
    "sending_address_of_cloud_sign",
];
const DEAL_CONTACTS: &[&str] = &[
    "dennwa",
    "dennwabangou",
    "bpo_29",
    "telephone_number",
    "tel_top",
];
const DEAL_PLACES: &[&str] = &[
    "head_office_address",
    "head_office_address_kana",
    "mailing_address",
];
const FREE_MAIL: &[&str] = &[
    "gmail.com",
    "yahoo.co.jp",
    "icloud.com",
    "outlook.jp",
    "outlook.com",
    "hotmail.com",
    "hotmail.co.jp",
    "docomo.ne.jp",
    "ezweb.ne.jp",
    "au.com",
    "softbank.ne.jp",
];

/// 集めている途中の (言葉, 短すぎて使えない言葉)
#[derive(Default)]
struct Bag(Vec<Word>, Vec<String>);

impl Bag {
    fn add(&mut self, from: &str, to: &str, source: &str) {
        let from = from.trim();
        if !words::usable(from) {
            self.too_short(from, source);
        } else if !self.0.iter().any(|w| words::same(&w.from, from)) {
            self.0.push(Word {
                from: from.into(),
                to: to.into(),
                source: source.into(),
                off: words::is_common(from),
            });
        }
    }
    /// 機械では探せない言葉。黙って捨てず、人に見てもらう
    fn too_short(&mut self, from: &str, source: &str) {
        let line = format!("{from}（{source}）");
        if from.chars().any(char::is_alphanumeric) && !self.1.contains(&line) {
            self.1.push(line);
        }
    }
    fn phone(&mut self, value: &str, source: &str) {
        for p in words::phones(value) {
            if p.chars().any(char::is_numeric) {
                self.add(&p, CONTACT, source);
            } else {
                self.look(&p, source);
            }
        }
    }
    /// 番号やメールの欄に入っていた、ほかの言葉
    fn look(&mut self, value: &str, source: &str) {
        if !words::is_common(value) {
            self.too_short(value, source);
        }
    }
    /// 拠点の名前。区切った部分だけでも見つける
    fn office(&mut self, value: &str, source: &str) {
        self.add(value, PLACE, source);
        for part in value.split(is_sep) {
            self.add(part, PLACE, source);
        }
    }
    fn person(&mut self, name: &str, to: &str, source: &str) {
        for f in words::name_forms(name) {
            self.add(&f, to, source);
        }
        for p in words::short_parts(name) {
            self.too_short(&p, source);
        }
    }
    fn mail(&mut self, mail: &str, source: &str) {
        self.add(mail, CONTACT, source);
        let domain = mail.split('@').nth(1).unwrap_or("").to_lowercase();
        if !zoom::is_internal(mail) && !FREE_MAIL.contains(&domain.as_str()) {
            self.site(&domain, source);
        }
    }
    fn site(&mut self, site: &str, source: &str) {
        let host = site
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_start_matches("www.");
        let host = host.split('/').next().unwrap_or("");
        self.add(host, CONTACT, source);
        // 社名にあたる部分だけでも見つける
        let head = host.split('.').next().unwrap_or("");
        if head.len() >= 4 {
            self.add(head, HIDDEN, source);
        }
    }
}

/// 取引名・拠点名の区切り
fn is_sep(c: char) -> bool {
    c.is_whitespace() || "_＿/／|｜()（）【】[]・-－、,".contains(c)
}

/// 前に同じ名前を足していれば、その置き換え先
fn known(words: &[Word], name: &str) -> Option<String> {
    let full = words::name_forms(name).into_iter().next()?;
    (words.iter().find(|w| words::same(&w.from, &full))).map(|w| w.to.clone())
}

/// 練習で使う言葉に入ってしまう言葉は使わない (練習の会社名まで止めてしまうため)
fn turn_off_common(list: &mut [Word], company: &str) {
    for w in list.iter_mut().filter(|w| !w.off) {
        let one = std::slice::from_ref(w);
        w.off = [
            company,
            "お客様",
            "弊社担当",
            "話者",
            HIDDEN,
            CONTACT,
            PLACE,
        ]
        .iter()
        .any(|t| words::remains(t, one));
    }
}

fn hs_err(e: HubSpotError) -> String {
    match e {
        HubSpotError::NotFound => "元の取引が HubSpot に見つかりません".into(),
        _ => {
            "HubSpot から元の取引を読めませんでした。少し待ってから、もう一度押してください".into()
        }
    }
}

/// 元の取引・会社・担当者・社員・録画の参加者から、言葉を集める。
/// HubSpot の読み取りが 1 つでも失敗したら `Err` (足りない一覧で先へ進まない)
pub async fn collect(
    hs: &HubSpotClient,
    zoom: &Zoom,
    env: &PracticeEnv,
    source_deal: &str,
    company: &str,
    recs: BTreeMap<Part, Rec>,
) -> Result<Borrow, String> {
    let mut bag = Bag::default();
    let mut notes = Vec::new();
    let (mut guests, mut staff) = (0, 0);
    let mut props = vec!["dealname"];
    for more in [
        DEAL_PEOPLE,
        DEAL_COMPANY,
        DEAL_OFFICES,
        DEAL_MAILS,
        DEAL_CONTACTS,
        DEAL_PLACES,
    ] {
        props.extend(more);
    }
    for (_, names) in DEAL_NAMES {
        props.extend(*names);
    }
    let deal = (hs.get_object_fresh("deals", source_deal, &props).await).map_err(hs_err)?;
    let get = |p: &BTreeMap<String, Option<String>>, k: &str| {
        p.get(k).cloned().flatten().unwrap_or_default()
    };

    for (kind, props) in [
        (
            "companies",
            &[
                "name", "domain", "website", "phone", "address", "address2", "city",
            ][..],
        ),
        (
            "contacts",
            &["lastname", "firstname", "email", "phone", "mobilephone"][..],
        ),
    ] {
        let (refs, more) =
            (hs.list_associations("deals", source_deal, kind).await).map_err(hs_err)?;
        if more {
            return Err("元の取引に付いた会社か担当者が多すぎて、全部は読めません".into());
        }
        let ids: Vec<String> = refs.into_iter().map(|r| r.id).collect();
        if ids.is_empty() {
            notes.push(format!(
                "元の取引に{}が付いていません。言葉を人が足してください",
                if kind == "companies" {
                    "会社"
                } else {
                    "担当者"
                }
            ));
            continue;
        }
        let rows = (hs.batch_read(kind, &ids, props).await).map_err(hs_err)?;
        if rows.len() < ids.len() {
            return Err("元の取引の会社か担当者を、全部は読めませんでした".into());
        }
        for (i, r) in rows.iter().enumerate() {
            let p = &r.properties;
            let v = |k: &str| get(p, k);
            if kind == "companies" {
                bag.add(&v("name"), company, "会社");
                for part in v("name").split([' ', '　', '・', '（', '(']) {
                    bag.add(part, company, "会社");
                }
                for k in ["domain", "website"] {
                    bag.site(&v(k), "会社のサイト");
                }
                bag.phone(&v("phone"), "会社の電話");
                for k in ["address", "address2", "city"] {
                    bag.add(&v(k), PLACE, "会社の住所");
                }
            } else {
                let to = guest_name(i);
                guests = i + 1;
                bag.person(
                    &format!("{} {}", v("lastname"), v("firstname")),
                    &to,
                    "担当者",
                );
                bag.mail(&v("email"), "担当者のメール");
                for k in ["phone", "mobilephone"] {
                    bag.phone(&v(k), "担当者の電話");
                }
            }
        }
    }

    let p = &deal.properties;
    for k in DEAL_COMPANY {
        bag.add(&get(p, k), company, "取引の会社名");
    }
    for (i, (source, keys)) in DEAL_NAMES.iter().enumerate() {
        let names: Vec<String> = (keys.iter().map(|k| get(p, k)))
            .filter(|n| !n.trim().is_empty())
            .collect();
        if names.is_empty() {
            continue;
        }
        // HubSpot の担当者と同じ名前なら、同じ「お客様〇」にする
        let to = names.iter().find_map(|n| known(&bag.0, n));
        let to = to.unwrap_or_else(|| {
            if i == 0 {
                guests = guests.max(1);
                return guest_name(0);
            }
            guests += 1;
            guest_name(guests - 1)
        });
        for n in &names {
            bag.person(n, &to, source);
        }
    }
    for k in DEAL_MAILS {
        for one in get(p, k).split(|c: char| c.is_whitespace() || "、,，;/<>＜＞".contains(c)) {
            if !one.contains(['@', '＠']) {
                bag.look(one, "取引のメール");
            } else if !env.is_boss(one) {
                bag.mail(&one.replace('＠', "@"), "取引のメール");
            }
        }
    }
    for k in DEAL_CONTACTS {
        bag.phone(&get(p, k), "取引の電話");
    }
    for k in DEAL_PLACES {
        bag.add(&get(p, k), PLACE, "取引の住所");
    }
    let name = get(p, "dealname");
    bag.add(&name, company, "取引名");
    // 取引名の部分より先に集める (同じ拠点の名前は「（場所）」に替える)
    for k in DEAL_OFFICES {
        bag.office(&get(p, k), "取引の拠点名");
    }
    for part in name.split(is_sep) {
        bag.add(part, HIDDEN, "取引名");
    }

    // 弊社の人。オーナー本人は練習にも出るので入れない
    let mut owners: BTreeSet<String> = DEAL_PEOPLE.iter().map(|k| get(p, k)).collect();
    owners.remove("");
    for id in owners {
        // 番号でなく、名前がそのまま入っている
        if !id.bytes().all(|b| b.is_ascii_digit()) {
            bag.person(&id, &staff_name(staff), "弊社の担当");
            staff += 1;
            continue;
        }
        let o = match hs.owner_by_id(&id, false).await {
            Err(HubSpotError::NotFound) => hs.owner_by_id(&id, true).await,
            r => r,
        };
        let o = match o {
            Err(HubSpotError::NotFound) => {
                notes.push("元の取引の弊社の担当に、HubSpot で見つからない人がいます。名前を人が足してください".into());
                continue;
            }
            r => r.map_err(|_| "HubSpot の社員の名前を読めませんでした")?,
        };
        let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        if !env.is_boss(&s("email")) {
            let full = format!("{} {}", s("lastName"), s("firstName"));
            bag.person(&full, &staff_name(staff), "弊社の担当");
            staff += 1;
            bag.add(&s("email"), CONTACT, "弊社の担当");
        }
    }

    // 録画の参加者
    for (part, rec) in &recs {
        let people = zoom.participants(&rec.uuid).await;
        if people.is_empty() {
            notes.push(format!(
                "{}の録画の参加者を読めませんでした。名前を人が足してください",
                part.label()
            ));
        }
        for (name, mail) in people {
            if env.is_boss(&mail) {
                continue;
            }
            let to = if let Some(to) = known(&bag.0, &name) {
                to
            } else if zoom::is_internal(&mail) {
                staff += 1;
                staff_name(staff - 1)
            } else {
                guests += 1;
                guest_name(guests - 1)
            };
            bag.person(&name, &to, "録画の参加者");
            if !mail.is_empty() {
                bag.mail(&mail, "録画の参加者");
            }
        }
    }

    turn_off_common(&mut bag.0, company);
    Ok(Borrow {
        source_deal: source_deal.into(),
        company: company.into(),
        recs,
        words: bag.0,
        short: bag.1,
        notes,
    })
}

fn letter(i: usize) -> String {
    match u8::try_from(i) {
        Ok(n) if n < 26 => char::from(b'A' + n).to_string(),
        _ => format!("{}", i + 1),
    }
}
fn guest_name(i: usize) -> String {
    format!("お客様{}", letter(i))
}
fn staff_name(i: usize) -> String {
    format!("弊社担当{}", letter(i))
}

/// 集めた一覧に替える。前に人が足した言葉・外した言葉は引き継ぎ、前の文は消す
pub async fn save_borrow(
    audit: &AuditDb,
    deal: &str,
    mut b: Borrow,
    by: &str,
) -> Result<(), String> {
    let _g = LOCK.lock().await;
    if let Some(old) = load(audit, deal).await? {
        // 前に借りた取引の言葉も残す (もう写した文が外へ出るのを止めるため)
        for w in old.words {
            match b.words.iter_mut().find(|x| words::same(&x.from, &w.from)) {
                Some(x) => x.off = w.off,
                None => b.words.push(w),
            }
        }
        for s in old.short {
            if !b.short.contains(&s) {
                b.short.push(s);
            }
        }
    }
    drop_texts(audit, deal).await?;
    write(audit, format!("{WORDS}{deal}"), &b, by).await
}

/// 人が言葉を足す・外す・戻す。足したら、もう置き換えた文にもすぐ効かせて OK を消し、
/// 作ったメモと議事も消す (足した言葉が残っているかもしれないため)。
/// 外したら、伏せすぎた文を戻せないので、文を消して読み直してもらう
pub async fn edit_words(
    audit: &AuditDb,
    deal: &str,
    add: Option<(&str, &str)>,
    off: Option<(&str, bool)>,
    by: &str,
) -> Result<(), String> {
    let _g = LOCK.lock().await;
    let mut b = load(audit, deal)
        .await?
        .ok_or("まだ録画を登録していません")?;
    let mut drop = false;
    if let Some((from, to)) = add {
        let (from, to) = (from.trim(), to.trim());
        if !words::usable(from) {
            return Err("短すぎて使えません（2 文字以上、番号は 8 桁以上）".into());
        }
        let to = if to.is_empty() { HIDDEN } else { to };
        b.words.retain(|w| !words::same(&w.from, from));
        b.words.push(Word {
            from: from.into(),
            to: to.into(),
            source: "人が足した".into(),
            off: false,
        });
        if b.words.iter().any(|w| words::remains(&w.to, &b.words)) {
            return Err(
                "置き換えた後の言葉に、元の言葉が入ってしまいます。別の言葉にしてください".into(),
            );
        }
    }
    if let Some((from, value)) = off {
        let w = (b.words.iter_mut())
            .find(|w| w.from == from)
            .ok_or("一覧に無い言葉です")?;
        drop = value && !w.off;
        w.off = value;
    }
    // 先に言葉を残す (途中で失敗しても、止める側の一覧は新しい)
    write(audit, format!("{WORDS}{deal}"), &b, by).await?;
    if drop {
        return drop_texts(audit, deal).await;
    }
    apply_words(audit, deal, &b.words, true, by).await
}

// ---------------------------------------------------------------------------
// 守り 1: 読んだらすぐ置き換える
// ---------------------------------------------------------------------------

/// 1 本を置き換える。一覧に無い話し手の名前も「話者A」に替え、その名前を言葉に足す
fn mask(raw: &str, people: &[(String, String)], env: &PracticeEnv, b: &mut Borrow) -> Masked {
    let plain = |s: &str| minutes::normalize(s);
    let mut bag = Bag(std::mem::take(&mut b.words), std::mem::take(&mut b.short));
    let mut alias: Vec<(String, String, bool)> = Vec::new();
    let utt = minutes::utterances(raw);
    let mut unknown = 0;
    for (speaker, _) in &utt {
        if speaker.is_empty() || alias.iter().any(|(k, _, _)| *k == plain(speaker)) {
            continue;
        }
        let mail = people
            .iter()
            .find(|(n, _)| plain(n) == plain(speaker))
            .map_or("", |(_, m)| m.as_str());
        let to = if env.is_boss(mail) {
            "弊社担当".to_string()
        } else {
            let to = known(&bag.0, speaker).unwrap_or_else(|| {
                unknown += 1;
                format!("話者{}", letter(unknown - 1))
            });
            bag.person(speaker, &to, "文字起こしの話し手");
            to
        };
        alias.push((plain(speaker), to, zoom::is_internal(mail)));
    }
    turn_off_common(&mut bag.0, &b.company);
    (b.words, b.short) = (bag.0, bag.1);
    let lines: Vec<String> = utt
        .iter()
        .map(|(speaker, said)| {
            let said = words::hide_shapes(&words::replace(said, &b.words));
            match alias.iter().find(|(k, _, _)| *k == plain(speaker)) {
                Some((_, to, _)) if !speaker.is_empty() => format!("{to}: {said}"),
                _ => said,
            }
        })
        .collect();
    let mut who: Vec<(String, bool)> = Vec::new();
    for (_, to, internal) in alias {
        if !who.iter().any(|(n, _)| *n == to) {
            who.push((to, internal));
        }
    }
    Masked {
        // 行をまたいで残った言葉も、ここでもう一度替える
        text: words::replace(&lines.join("\n"), &b.words),
        minutes: 0,
        people: who,
        read_at: now_iso8601(),
        ok_by: String::new(),
        ok_at: String::new(),
        ok_hash: String::new(),
    }
}

/// 録画の文字起こしを読み、置き換えた文だけを残す。返すのは字数
pub async fn read_part(
    audit: &AuditDb,
    zoom: &Zoom,
    env: &PracticeEnv,
    deal: &str,
    part: Part,
    by: &str,
) -> Result<usize, String> {
    let b = load(audit, deal)
        .await?
        .ok_or("まだ録画を登録していません")?;
    let rec = (b.recs.get(&part).cloned()).ok_or("この段の録画を登録していません")?;
    let path = format!("/meetings/{}/recordings", zoom::encode_uuid(&rec.uuid));
    let r = zoom.get(&path, &[]).await;
    let body = match &r {
        Some(x) if x.status == 200 => &x.body,
        Some(x) => {
            return Err(format!(
                "録画を読めませんでした（Zoom の返事 {}）",
                x.status
            ))
        }
        None => return Err("Zoom から返事がありませんでした".into()),
    };
    let files = body["recording_files"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let (Some(raw), _) = zoom.transcript(&files).await else {
        return Err("録画はありますが、文字起こしを読めませんでした".into());
    };
    if raw.chars().count() < MIN_CHARS {
        return Err("文字起こしが短すぎて使えません".into());
    }
    let people = zoom.participants(&rec.uuid).await;

    let _g = LOCK.lock().await;
    // 読んでいる間に言葉が変わっていれば、新しい一覧で置き換える
    let mut b = load(audit, deal)
        .await?
        .ok_or("まだ録画を登録していません")?;
    if b.recs.get(&part) != Some(&rec) {
        return Err("読んでいる間に録画の登録が変わりました。もう一度押してください".into());
    }
    let before = b.clone();
    let mut m = mask(&raw, &people, env, &mut b);
    m.minutes = body["duration"].as_i64().unwrap_or(0);
    if words::remains(&m.text, &b.words) {
        return Err("置き換えた後にも元の言葉が残りました。残していません".into());
    }
    if b != before {
        write(audit, format!("{WORDS}{deal}"), &b, by).await?;
        // 話し手の名前が増えたので、ほかの段の文と作ったものにも効かせる
        apply_words(audit, deal, &b.words, false, by).await?;
    }
    write(audit, text_key(deal, part), &m, by).await?;
    Ok(m.text.chars().count())
}

// ---------------------------------------------------------------------------
// 守り 2: 人の OK
// ---------------------------------------------------------------------------

/// OK を付ける・外す。`seen` は画面で読んだ文の要約値。今の文と違えば付けない
pub async fn set_ok(
    audit: &AuditDb,
    deal: &str,
    part: Part,
    seen: &str,
    ok: bool,
    by: &str,
) -> Result<(), String> {
    let _g = LOCK.lock().await;
    let mut m = load_text(audit, deal, part)
        .await?
        .ok_or("まだ文字起こしを読んでいません")?;
    m.clear_ok();
    if ok {
        if seen != hash(&m.text) {
            return Err("読んだ後に文が変わっています。もう一度読んでください".into());
        }
        (m.ok_by, m.ok_at, m.ok_hash) = (by.into(), now_iso8601(), seen.into());
    }
    write(audit, text_key(deal, part), &m, by).await
}

/// 使ってよい文。OK があり、その後に変わっておらず、今の一覧の言葉が残っていないものだけ
pub async fn approved(
    audit: &AuditDb,
    deal: &str,
    part: Part,
) -> Result<(Borrow, Rec, Masked), String> {
    let b = load(audit, deal)
        .await?
        .ok_or("まだ録画を登録していません")?;
    let rec = (b.recs.get(&part).cloned()).ok_or("この段の録画を登録していません")?;
    let m = load_text(audit, deal, part)
        .await?
        .ok_or("まだ文字起こしを読んでいません")?;
    if !m.is_ok() {
        return Err("置き換えた文を人が読んで OK を押すまで、使えません".into());
    }
    if words::remains(&m.text, &b.words) {
        return Err("元の顧客の言葉が残っています。言葉の一覧を見直してください".into());
    }
    Ok((b, rec, m))
}

// ---------------------------------------------------------------------------
// 商談メモ・議事を作る
// ---------------------------------------------------------------------------

/// 作り始めた印を残す。もう作っている途中なら `Err`
pub async fn start(audit: &AuditDb, deal: &str, part: Part, by: &str) -> Result<(), String> {
    let _g = LOCK.lock().await;
    let (_, _, m) = approved(audit, deal, part).await?;
    if (load_made(audit, deal, part).await?).is_some_and(|m| m.state == MakeState::Making) {
        return Err("いま作っています".into());
    }
    let made = Made {
        state: MakeState::Making,
        at: now_iso8601(),
        text_hash: hash(&m.text),
        error: String::new(),
        html: String::new(),
        lines: vec![],
    };
    write(audit, made_key(deal, part), &made, by).await
}

/// 作って残す ([`start`] の後に裏で呼ぶ)
pub async fn make(audit: &AuditDb, mm: &MiniMax, deal: &str, part: Part, by: &str) {
    let r = make_inner(audit, mm, deal, part).await;
    let (state, text_hash, html, lines, error) = match r {
        Ok((h, html, lines)) => (MakeState::Done, h, html, lines, String::new()),
        Err(e) => (MakeState::Failed, String::new(), String::new(), vec![], e),
    };
    let mut made = Made {
        state,
        at: now_iso8601(),
        text_hash,
        error,
        html,
        lines,
    };
    let _g = LOCK.lock().await;
    // 作っている間に文か言葉を消していれば、作ったものも残さない
    let (Ok(Some(b)), Ok(Some(m))) = (load(audit, deal).await, load_text(audit, deal, part).await)
    else {
        return;
    };
    // 作っている間に文か言葉が変わっていれば、中身は残さない
    if made.state == MakeState::Done && (made.text_hash != hash(&m.text) || made.remains(&b.words))
    {
        made = Made {
            state: MakeState::Failed,
            text_hash: String::new(),
            error: "作っている間に文か言葉が変わりました。もう一度押してください".into(),
            html: String::new(),
            lines: vec![],
            ..made
        };
    }
    if write(audit, made_key(deal, part), &made, by).await.is_err() {
        tracing::warn!("flow: 練習の録画から作ったものを残せませんでした");
    }
}

pub fn minimax() -> Option<MiniMax> {
    MiniMax::from_env(AI_CALLS)
}

async fn make_inner(
    audit: &AuditDb,
    mm: &MiniMax,
    deal: &str,
    part: Part,
) -> Result<(String, String, Vec<String>), String> {
    let (b, rec, m) = approved(audit, deal, part).await?;
    let r = if part == Part::Deal {
        (deal_note(mm, &b, &rec, &m).await).map(|html| (html.clone(), note_lines(&html)))
    } else {
        (mtg(mm, &b, part, &rec, &m).await).map(|o| (String::new(), mtg_lines(&o)))
    };
    let (html, lines) = match r {
        Ok(v) => v,
        // 枠の残りが下限を切った・鍵が断られたなどの理由があれば添える
        Err(_) => {
            let why = mm.stop_reason().await;
            let why = why.map_or(String::new(), |w| format!("（{w}）"));
            return Err(format!(
                "AI が作れませんでした{why}。少し待ってから、もう一度押してください"
            ));
        }
    };
    if words::remains(&html, &b.words) || lines.iter().any(|l| words::remains(l, &b.words)) {
        return Err("作った文に元の顧客の言葉が残っています。残していません".into());
    }
    Ok((hash(&m.text), html, lines))
}

/// 商談メモ。本番と同じプロンプト・引用の照合・組み立てを使う
async fn deal_note(mm: &MiniMax, b: &Borrow, rec: &Rec, m: &Masked) -> Result<String, String> {
    let meta = Meta {
        topic: format!("{} 商談", b.company),
        start_jst: rec.starts_at.clone(),
        duration_min: m.minutes,
        // メールのある人を弊社の人とみなす決まりなので、印だけを入れる
        participants: (m.people.iter())
            .map(|(n, internal)| {
                (
                    n.clone(),
                    if *internal { "-".into() } else { String::new() },
                )
            })
            .collect(),
    };
    let ask = |stage: Stage, body: String| async move {
        let opts = CallOpts {
            model: Some(note::M3_MODEL.into()),
            stream: Some(true),
            ..Default::default()
        };
        let keys = stage.keys();
        let r = (mm.call_checked_reply(&body, "", &keys, AI_TIMEOUT, None, &opts)).await;
        r.obj.map(Value::Object)
    };
    // 前段が読めなくても、後段だけで読めることが多い (本番と同じ)
    let s1 = ask(Stage::One, note::stage1_body(&meta, &m.text))
        .await
        .unwrap_or(Value::Null);
    let mut out = ask(Stage::Two, note::stage2_body(&meta, &m.text, &s1))
        .await
        .ok_or("")?;
    note::verify(&mut out, &m.text);
    let source = format!("{}\n{}\n{}", m.text, meta.topic, b.company);
    let dropped = note::drop_foreign(&mut out, &source);
    out["customer_name"] = json!(b.company);
    let host = (m.people.iter())
        .find(|(_, internal)| *internal)
        .map_or("弊社担当", |(n, _)| n.as_str());
    Ok(note::render_note_html(
        &NoteRow {
            uuid: "practice",
            start_jst: &rec.starts_at,
            duration_min: m.minutes,
            host_name: host,
            vtt_chars: m.text.chars().count(),
        },
        out.as_object().unwrap_or(&Map::new()),
        "練習",
        "過去の録画の名前などを置き換えて作成",
        note::M3_MODEL,
        &dropped,
    ))
}

/// 画面に出す行 (段落・箇条書きごと)
fn note_lines(html: &str) -> Vec<String> {
    html.replace("</p>", "\n")
        .replace("<li>", "\n・")
        .replace("<br>", "\n")
        .lines()
        .map(|l| words::plain(l).trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// 議事。本番の夜の回と同じ読み方をする
async fn mtg(
    mm: &MiniMax,
    b: &Borrow,
    part: Part,
    rec: &Rec,
    m: &Masked,
) -> Result<Map<String, Value>, String> {
    let people: Vec<Value> = (m.people.iter())
        .map(|(n, internal)| json!({"name": n, "email": if *internal { "-" } else { "" }}))
        .collect();
    let row = json!({
        "uuid": "practice", "topic": format!("{} {}", b.company, part.label()),
        "start_jst": rec.starts_at, "duration_min": m.minutes, "participants": people,
    });
    minutes::read_text(mm, &row, &m.text).await
}

fn mtg_lines(o: &Map<String, Value>) -> Vec<String> {
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").trim().to_string();
    let v = Value::Object(o.clone());
    let mut out = vec![format!("種別: {}", s(&v, "mtg_type"))];
    let p = &v["saiyou_shinchoku"];
    let counts: Vec<String> = [
        ("応募", "oubo"),
        ("書類", "shorui"),
        ("面接", "mensetsu"),
        ("内定", "naitei"),
        ("入社", "nyuusha"),
    ]
    .iter()
    .filter(|(_, k)| !s(p, k).is_empty())
    .map(|(l, k)| format!("{l} {}", s(p, k)))
    .collect();
    if !counts.is_empty() {
        out.push(format!(
            "採用の進み: {}（{}）",
            counts.join("、"),
            s(p, "shuukei_kikan")
        ));
    }
    for (label, key) in [
        ("決めた打ち手", "shisaku"),
        ("懸念", "kenen"),
        ("前向きな話", "zenmuki"),
    ] {
        for x in v[key].as_array().into_iter().flatten() {
            out.push(format!("{label}: {}", s(x, "point")));
        }
    }
    for y in v["yakusoku"].as_array().into_iter().flatten() {
        let (who, due) = (s(y, "owner"), s(y, "due"));
        let or = |t: String| {
            if t.is_empty() {
                "記載なし".into()
            } else {
                t
            }
        };
        out.push(format!(
            "宿題: {}（だれ: {}、期限: {}）",
            s(y, "task"),
            or(who),
            or(due)
        ));
    }
    let k = &v["keiyaku"];
    out.push(
        format!("契約: {} {}", s(k, "joutai"), s(k, "manryou_jiki"))
            .trim_end()
            .into(),
    );
    let r = &v["kaiyaku_risk"];
    out.push(format!(
        "解約のリスク: {}（{}）",
        s(r, "level"),
        s(r, "riyuu")
    ));
    if !s(&v, "next_mtg").is_empty() {
        out.push(format!("次回の予定: {}", s(&v, "next_mtg")));
    }
    out
}

/// 練習の取引に付ける商談メモ。文を変えた・OK を外した後の古いメモは出さない。
/// 返すのは (動作の名前, 動作)。動かすのは門
pub async fn note_act(audit: &AuditDb, deal: &str) -> Result<(String, Act), String> {
    let (_, rec, m) = approved(audit, deal, Part::Deal).await?;
    let made = (load_made(audit, deal, Part::Deal).await?)
        .filter(|x| x.state == MakeState::Done)
        .ok_or("まだ商談メモを作っていません")?;
    if made.text_hash != hash(&m.text) {
        return Err("文字起こしを変えた後に、商談メモを作り直していません".into());
    }
    let at = zoom::jst_to_utc(&rec.starts_at).ok_or("商談の日時を読めません")?;
    Ok((
        format!("商談メモ@{}", rec.starts_at),
        Act::Note {
            html: made.html,
            at: at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        },
    ))
}
