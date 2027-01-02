//! C3: メールの段 (`CS_MTG実施日_メール由来`・`CS_メール履歴`・`CS_MTG実施日_Zoom由来`) を作る (書かない)。
//!
//! 元は非公開リポジトリの夜の更新の段 `mail`:
//! `nightly_delta.py` (前回の続きの日から変わった HubSpot のメールを読み、取引ごとの紐づけと 1 通ごとの読みを直す)
//! → `shared_room.py` (担当者・取引の担当者 (コンタクト)・Zoom の個人の部屋の番号を読む)
//! → `history.py` (メールに出た Zoom の会議番号の開催を Zoom で確かめ、件名の会社名でも付け、3 つの表を作る)。
//!
//! HubSpot のメールと Zoom は読むだけ。範囲は今の夜の更新と同じ (追っている取引のメールと、その会議番号)。
//! AI の段 (`mail_kind_backfill`・MiniMax で新しく読む所) は使わない (C6 で扱う)。ただし、前の夜までに MiniMax が
//! 読んで 1 通ごとの読みに残した種類と日付 (`_llm`) は、Python の夜の更新 (`CONSULTING_MAIL_LLM=1`) と同じく使う
//! (`apply_llm`)。使わないと、保存済みの読みで種類の付いたメールが「種類なし」になったり表から消えたりする。
//! メールの本文・相手の名前・会議の名前はログに出さない (数だけ)。
//!
//! Python と違うところ: 一時的な失敗で取引を 1 件ずつ外して続ける仕組み (`read_retry` の `exclude` / `read_one`)
//! は写していない。失敗したら段ごと止める。

pub mod ev;
pub mod llm;
pub mod names;
pub mod resolver;
pub mod text;
pub mod times;
pub mod topic;
pub mod zcache;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Utc};
use futures::StreamExt;
use serde_json::{json, Map, Value};

use self::resolver::{
    deals_from, decide, settle, shared_numbers, Contact, Directory, Owner, Part, Resolver,
};
use self::text::{
    application_report, body_head, classify, extract, has_mtg_word, jst, parse_ts, py_iso,
    resolve_deal, Mail, Opts,
};
use self::topic::{Fact, RepointMail, NUMBER_LABEL, TOPIC_LABEL};
use self::zcache::ZoomCache;
use super::{Previous, Table};
use crate::crm::talk_review::zoom::{ZoomClient, ZoomError};
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const TAB_MAIL_DATES: &str = "CS_MTG実施日_メール由来";
pub const TAB_HISTORY: &str = "CS_メール履歴";
/// 種類の決まらないメールも、取引に付いていれば `CS_メール履歴` に出す (2026-12-24 オーナー決定。Python の
/// `history.kind_or_none` と同じ)。シートの大きさのため、この日より前に送受信したものは出さない
pub const NO_KIND: &str = "種類なし";
const NO_KIND_SINCE: &str = "2026-10-01";
/// 上の日を変える (空にすると「種類なし」を出さない)
const NO_KIND_SINCE_ENV: &str = "CONSULTING_MAIL_NO_KIND_SINCE";

/// 読んで別の拠点と決めた組は付け直さない (会議番号をたどる段にも渡らない。Python の `drop_mails`)。
/// `CS_外した結び付け` が無ければ何もしない (無いときに止めるのは夜の更新の `extras::Extras::read`)
fn drop_excluded(
    previous: &Previous,
    graph: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<(), C3Error> {
    if let Some(t) = previous.tables.get(super::extras::TAB_EXCLUDED) {
        super::extras::Excluded::from_table(t)
            .map_err(C3Error::Stopped)?
            .drop_from_graph(graph);
    }
    Ok(())
}

/// その会社の人が入ったメールだけを付ける取引 (取引の番号のカンマ区切り)。空なら何もしない
const OWN_MAIL_DEALS_ENV: &str = "CONSULTING_OWN_MAIL_DEALS";
/// 社外の相手に数えないドメイン (会議・通知の仕組み。含まれていれば当たり。Python の `excluded_links.SYSTEM` から
/// 社内のドメインを除いたもの)
const SYSTEM_DOMAINS: [&str; 14] = [
    "docs.google.com",
    "zoom.us",
    "hubspot.com",
    "jinjer.biz",
    "hubspot-inbox.com",
    "google.com",
    "indeedemail.com",
    "indeed.com",
    "slack.com",
    "sharepoint",
    "hrhacker",
    "airregi",
    "recruit",
    "googlemail.com",
];

/// 会社のドメインとみなさない、個人用のメールのドメイン (Python の `excluded_links.FREE` と同じ)
const FREE_DOMAINS: [&str; 36] = [
    "gmail.com",
    "googlemail.com",
    "yahoo.co.jp",
    "yahoo.com",
    "ymail.ne.jp",
    "icloud.com",
    "me.com",
    "mac.com",
    "outlook.jp",
    "outlook.com",
    "hotmail.co.jp",
    "hotmail.com",
    "live.jp",
    "live.com",
    "msn.com",
    "aol.com",
    "docomo.ne.jp",
    "ezweb.ne.jp",
    "au.com",
    "softbank.ne.jp",
    "i.softbank.jp",
    "vodafone.ne.jp",
    "ymobile.ne.jp",
    "nifty.com",
    "biglobe.ne.jp",
    "ocn.ne.jp",
    "so-net.ne.jp",
    "plala.or.jp",
    "dion.ne.jp",
    "tokai.or.jp",
    "eonet.ne.jp",
    "asahi-net.or.jp",
    "infoweb.ne.jp",
    "jcom.home.ne.jp",
    "jcom.zaq.ne.jp",
    "wakwak.com",
];

/// 設定の取引の番号。数字でないものがあれば止める (書き間違いで、黙って効かないことが無いように)
fn own_mail_deals(raw: &str) -> Result<BTreeSet<String>, C3Error> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match s.bytes().all(|b| b.is_ascii_digit()) {
            true => Ok(s.to_string()),
            false => Err(C3Error::Stopped(format!(
                "{OWN_MAIL_DEALS_ENV} に、取引の番号でないものがあります"
            ))),
        })
        .collect()
}

/// 文字の中のメールアドレス (小文字)
fn addresses<'a>(texts: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[\w.+'-]+@[\w.-]+").expect("正規表現"));
    texts
        .into_iter()
        .flat_map(|t| RE.find_iter(t))
        .map(|m| m.as_str().to_lowercase())
        .collect()
}

/// 取引の会社のドメイン = HubSpot の会社のドメイン + 担当者のアドレスのドメイン。会社のドメインと実際のメールの
/// ドメインが違う会社がある。個人用・プロバイダと、社内・会議の仕組みは入れない (Python の `company_domains`)
fn company_domains(
    own: &BTreeSet<String>,
    firms: impl IntoIterator<Item = String>,
    internal: &[String],
) -> BTreeSet<String> {
    own.iter()
        .filter_map(|a| Some(a.split_once('@')?.1.to_string()))
        .chain(firms.into_iter().map(|d| d.trim().to_lowercase()))
        .filter(|d| {
            !d.is_empty()
                && !SYSTEM_DOMAINS.iter().any(|s| d.contains(s))
                && !internal.iter().any(|s| d.contains(&s.to_lowercase()))
                && !FREE_DOMAINS
                    .iter()
                    .any(|f| d == f || d.ends_with(&format!(".{f}")))
        })
        .collect()
}

/// 社外の相手がいて、その中に取引の会社の人が 1 人もいないメールか
fn other_company(
    mail: &BTreeSet<String>,
    own: &BTreeSet<String>,
    domains: &BTreeSet<String>,
    internal: &[String],
) -> bool {
    let domain = |a: &str| a.split_once('@').map_or("", |x| x.1).to_string();
    let ours = |a: &String| {
        let at = domain(a);
        own.contains(a)
            || domains
                .iter()
                .any(|d| at == *d || at.ends_with(&format!(".{d}")))
    };
    let outside = |a: &String| {
        let at = domain(a);
        !SYSTEM_DOMAINS.iter().any(|s| at.contains(s))
            && !internal.iter().any(|s| at.contains(&s.to_lowercase()))
    };
    !mail.iter().any(ours) && mail.iter().any(outside)
}

/// 設定の取引から、他社あてのメールを外す (Python の `drop_other_companies`)。
///
/// HubSpot の自動の記録が、別の会社とのメールを同じ取引に付け続けることがある。1 通ずつ番号で外すと増えた分に
/// 効かないので、この取引には、その会社の人 (取引の担当者のアドレスか、`company_domains`) が差出人・宛先・CC に
/// いるメールだけを付ける。読めないメールは外さない。電話と MTG の結び付けは変えない。
/// 外した数を返す。会社の人が分からない取引は外さず、その数を 2 つ目に返す
async fn drop_other_companies(
    hs: &Hs<'_>,
    deals: &BTreeSet<String>,
    internal: &[String],
    graph: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<(usize, usize), C3Error> {
    let ids: Vec<String> = deals
        .iter()
        .filter(|d| graph.get(*d).is_some_and(|m| !m.is_empty()))
        .cloned()
        .collect();
    if ids.is_empty() {
        return Ok((0, 0));
    }
    let flat = |m: &BTreeMap<String, BTreeSet<String>>| -> Vec<String> {
        let all: BTreeSet<String> = m.values().flatten().cloned().collect();
        all.into_iter().collect()
    };
    let contacts = hs.assoc("deals", "contacts", &ids).await?;
    let companies = hs.assoc("deals", "companies", &ids).await?;
    let people = hs
        .read_props(
            "contacts",
            &flat(&contacts),
            &["email", "hs_additional_emails"],
        )
        .await?;
    let firms = hs
        .read_props("companies", &flat(&companies), &["domain"])
        .await?;
    let (mut cut, mut unknown) = (0, 0);
    for did in &ids {
        let of = |m: &BTreeMap<String, BTreeSet<String>>| m.get(did).cloned().unwrap_or_default();
        let own = addresses(
            of(&contacts)
                .iter()
                .filter_map(|c| people.get(c))
                .flat_map(|p| p.values().map(String::as_str)),
        );
        let domains = company_domains(
            &own,
            of(&companies)
                .iter()
                .filter_map(|c| firms.get(c)?.get("domain").cloned()),
            internal,
        );
        if own.is_empty() && domains.is_empty() {
            unknown += 1;
            continue;
        }
        let mids: Vec<String> = graph[did].iter().cloned().collect();
        let mails = hs
            .read_mails(
                &mids,
                &[
                    "hs_email_from_email",
                    "hs_email_to_email",
                    "hs_email_cc_email",
                ],
            )
            .await?;
        let kept = graph.get_mut(did).expect("取引");
        kept.retain(|m| {
            !mails.get(m).is_some_and(|p| {
                other_company(
                    &addresses(p.values().map(String::as_str)),
                    &own,
                    &domains,
                    internal,
                )
            })
        });
        cut += mids.len() - kept.len();
    }
    Ok((cut, unknown))
}

/// 種類。決まらないものは「種類なし」(送受信が `since` 以降のとき)、書かないものは空
fn kind_or_none(kind: String, sent: Option<&DateTime<FixedOffset>>, since: &str) -> String {
    if !kind.is_empty() {
        return kind;
    }
    match sent {
        Some(t) if !since.is_empty() && t.date_naive().to_string().as_str() >= since => {
            NO_KIND.to_string()
        }
        _ => kind,
    }
}
pub const TAB_ZOOM: &str = "CS_MTG実施日_Zoom由来";
pub const STATE_TABLE: &str = "CS_日次状態";
pub const MAIL_DATE_COLS: [&str; 5] = ["deal_id", "date", "kind", "source", "certainty"];
pub const HISTORY_COLS: [&str; 8] = [
    "deal_id",
    "送信日時（JST）",
    "向き",
    "件名",
    "種類",
    "zoom_meeting_id",
    "zoom_held",
    "mail_id",
];
pub const ZOOM_COLS: [&str; 10] = [
    "deal_id",
    "date",
    "kind",
    "source",
    "certainty",
    "zoom_meeting_id",
    "start_jst",
    "end_jst",
    "uuid",
    "period",
];

/// 本文の読み取りで読む項目 (Python の `step1_fetch_emails.MAIL_PROPS`)
const MAIL_PROPS: [&str; 8] = [
    "hs_email_subject",
    "hs_email_text",
    "hs_email_html",
    "hs_timestamp",
    "hs_email_direction",
    "hs_email_status",
    "hs_email_to_email",
    "hs_email_from_email",
];
/// 納品管理の「完了・終了」系のステージ (Python の `_common.DONE_STAGES`)
const DONE_STAGES: [&str; 5] = ["66848546", "52016159", "52016158", "1016664339", "90598807"];
const SEARCH_PAGE: usize = 200;
const SIGNAL_VERSION: i64 = 8;
const ZOOM_EVIDENCE_VERSION: i64 = 2;
const MAIL_DATE_CERTAINTY: &str = "推定(±1日 83.3%)";
const PREVIOUS_BASIS: &str = "先日は御礼と直前7日以内の予定日";
const REPOINT_TEXT: usize = 20000;
/// 状態の中で読むファイル (Python の `nightly.ARTIFACTS` の一部)
const A_HITS: &str = "consulting_mtg_mail/mail_hits.jsonl";
const A_GRAPH: &str = "consulting_mtg_mail/deal_email_map.json";
const A_SIGNALS: &str = "consulting_mtg_mail/mail_history_signals.jsonl";
/// 1 通ごとの読み (`CS_日次状態` の中のファイル)。過去分の読み取りがこの中の `_llm` を足す
pub const SIGNALS_FILE: &str = A_SIGNALS;
const A_EVIDENCE: &str = "consulting_mtg_mail/zoom_evidence.jsonl";
const A_EVIDENCE_VERSION: &str = "consulting_mtg_mail/zoom_evidence_version.json";
const A_BACKLOG: &str = "consulting_mtg_mail/nightly_body_backlog.json";
const A_REPOINT: &str = "consulting_mtg_mail/repoint_mails.jsonl";
const A_ZOOM_CACHE: &str = "consulting_mtg_mail/zoom_cache.json";
const A_ZOOM_CACHE_DATE: &str = "consulting_mtg_mail/zoom_cache_date.json";
const A_READ_RETRY: &str = "consulting_dashboard/read_retry.json";
const A_MAIL_HISTORY: &str = "consulting_mtg_mail/mail_history.jsonl";
const A_ZOOM_HELD: &str = "consulting_mtg_mail/zoom_held_dates.json";
const A_RECORDING_LINKS: &str = "consulting_mtg_mail/recording_id_links.jsonl";
const A_TOPIC_CONFLICTS: &str = "consulting_mtg_mail/id_topic_conflicts.jsonl";

/// C3 が止まった理由
#[derive(Debug)]
pub enum C3Error {
    HubSpot(HubSpotError),
    Zoom(String),
    Stopped(String),
}

impl std::fmt::Display for C3Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HubSpot(e) => write!(f, "HubSpot: {e}"),
            Self::Zoom(e) => write!(f, "Zoom: {e}"),
            Self::Stopped(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for C3Error {}

impl From<HubSpotError> for C3Error {
    fn from(e: HubSpotError) -> Self {
        Self::HubSpot(e)
    }
}

/// C3 の結果
#[derive(Debug, Default, serde::Serialize)]
pub struct C3Outcome {
    /// 3 つの表 (出力の JSON には入れない)
    #[serde(skip)]
    pub tables: BTreeMap<String, Table>,
    /// 読み直したメールの読み (突き合わせ用)
    #[serde(skip)]
    pub changed_signals: BTreeMap<String, Value>,
    /// 次の回へ引き継ぐ `zoom_evidence.jsonl` の行 (C4 のリンクの段が読む)
    #[serde(skip)]
    pub zoom_evidence: Vec<Value>,
    /// 取引 → メール (`deal_email_map.json`。C4 のリンクの段が読む)
    #[serde(skip)]
    pub graph: BTreeMap<String, Vec<String>>,
    /// 案内メールの会議番号で取引が分かる録画 (`recording_id_links.jsonl`。台帳を渡したときだけ)
    #[serde(skip)]
    pub recording_links: Vec<Value>,
    /// 次の夜へ引き継ぐファイル (`CS_日次状態` に入れるパス → 中身)。Python の `nightly_delta.py` と
    /// `history.py` が書くもの
    #[serde(skip)]
    pub artifacts: crate::consulting_sync::state::OutArts,
    /// 次の夜へ渡す 1 通ごとの読みのうち、今の版の MiniMax の読み (`_llm`) が無い通の数
    pub mail_backlog: usize,
    pub since: String,
    pub warnings: Vec<String>,
    pub stats: BTreeMap<String, String>,
    pub hubspot_requests: u32,
    pub zoom_requests: u32,
    pub took_secs: u64,
    /// 書いてよい形か (前回の表との確かめが全部通ったか)
    pub ready_to_write: bool,
    /// 書いてはいけない理由 (空なら書いてよい)
    pub write_blockers: Vec<String>,
    /// 前の夜の控えが無くて、メールの表を前の夜と比べられなかった所 (`CS_メタ` と `CS_夜の記録` に出す)
    pub compare_notes: Vec<String>,
}

/// `CS_日次状態` (gzip の JSON を base64 で分けた行) の中のファイル (パス → 中身の文字)
pub fn state_artifacts(t: &Table) -> Result<HashMap<String, String>, String> {
    Ok(super::state::decode(t)?.artifacts)
}

/// 前回の `CS_日次状態` の中のファイル。読み解いた中身があればそれを使う (同じ中身を段ごとに複製しない)
/// 前回の控え。夜の更新が読み解いて渡していればそれを使い、無ければ `CS_日次状態` の表を読み解く
/// (夜の更新は読み解いた後に表を手放すので、表が無くてもよい)
pub fn previous_artifacts(
    previous: &super::Previous,
) -> Result<std::sync::Arc<super::state::Arts>, String> {
    match &previous.artifacts {
        Some(a) => Ok(a.clone()),
        None => {
            let t = previous
                .tables
                .get(STATE_TABLE)
                .ok_or_else(|| format!("{STATE_TABLE} を読めていません"))?;
            Ok(std::sync::Arc::new(super::state::decode_to_files(t)?.arts))
        }
    }
}

pub(crate) fn jsonl(s: Option<String>) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for line in s.as_deref().unwrap_or("").lines() {
        let line = line.trim();
        if !line.is_empty() {
            out.push(serde_json::from_str(line).map_err(|_| "状態の行が読めません".to_string())?);
        }
    }
    Ok(out)
}

/// 1 行ずつ読んで渡す (全部の行を JSON の値で同時に持たない)
pub(crate) fn jsonl_each(s: Option<String>, mut f: impl FnMut(Value)) -> Result<(), String> {
    for line in s.as_deref().unwrap_or("").lines() {
        let line = line.trim();
        if !line.is_empty() {
            f(serde_json::from_str(line).map_err(|_| "状態の行が読めません".to_string())?);
        }
    }
    Ok(())
}

/// 一気に増える所の手前で、上限を超えそうなら止める (書かない・前の表のまま)
fn near_limit_or_stop(jump_mb: u64) -> Result<(), C3Error> {
    match super::near_limit(jump_mb) {
        Some((used, limit)) => {
            tracing::error!(
                used_mb = used >> 20,
                limit_mb = limit >> 20,
                jump_mb,
                "consulting sync: メモリが上限に近いので夜の更新だけを止めます (前の表のまま)"
            );
            Err(C3Error::Stopped(format!(
                "メモリが上限 {} MB に近いので止めました ({} MB に、この先 {jump_mb} MB 増える見込み)",
                limit >> 20,
                used >> 20
            )))
        }
        None => Ok(()),
    }
}

/// 1 通の読み (`mail_history_signals.jsonl` の 1 行) のうち、組み立てに使う所。
/// 次の回へは `line` (JSON の値をそのまま書いた文字) を書く。
/// JSON の値のまま 10 万通余りを持つと 0.3GB を超えるため、使う所だけを取り出して持つ
pub(crate) struct Sig {
    line: Box<str>,
    id: String,
    subject: String,
    direction: String,
    ts: String,
    times: Vec<(String, i64)>,
    zoom_ids: Vec<String>,
    // 1 割ほどの通にしか無い。JSON の値のまま持つと重いので文字で持ち、使うときに読む
    base: Option<Box<str>>,
    reply: Option<Box<str>>,
    previous: Option<Box<str>>,
    application: bool,
    resched: bool,
    scheduling: bool,
    /// 保存済みの MiniMax の読み (`_llm`) が付いているか (前の夜と数を比べる)
    has_llm: bool,
    /// `_llm` が今の版 (`llm::VERSION`) か (積み残しを数える。Python の `failure_ledger.backlog`)
    llm_current: bool,
}

impl Sig {
    /// `llm` のときは、保存済みの MiniMax の読み (`_llm`) を当てた値で組み立てる (`line` は元の行のまま)
    fn new(raw: &Value, llm: bool) -> Self {
        let applied = if llm { apply_llm(raw) } else { None };
        let v = applied.as_ref().unwrap_or(raw);
        let obj = |k: &str| {
            v.get(k)
                .filter(|x| !x.is_null())
                .map(|x| x.to_string().into_boxed_str())
        };
        let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        Self {
            line: raw.to_string().into_boxed_str(),
            id: sv(v, "id"),
            subject: sv(v, "subject"),
            direction: sv(v, "direction"),
            ts: sv(v, "ts"),
            times: v
                .get("_times")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|t| {
                    Some((
                        t.get(0).and_then(Value::as_str)?.to_string(),
                        t.get(1).and_then(Value::as_i64)?,
                    ))
                })
                .collect(),
            zoom_ids: strs(v.get("zoom_ids")),
            base: obj("_base"),
            reply: obj("_reply"),
            previous: obj("_previous"),
            application: flag("_application"),
            resched: flag("_resched"),
            scheduling: flag("_scheduling"),
            has_llm: raw.get("_llm").is_some_and(Value::is_object),
            llm_current: raw.pointer("/_llm/v").and_then(Value::as_i64) == Some(llm::VERSION),
        }
    }
}

/// 保存済みの MiniMax の読みを使うか (Python は `CONSULTING_MAIL_LLM=1` のとき。本番の夜の更新は 1)。`0` で使わない
pub fn llm_enabled() -> bool {
    std::env::var("CONSULTING_MAIL_LLM").map_or(true, |v| v.trim() != "0")
}

/// `_llm` の種類 (Python の `llm_kind.KINDS`)
const LLM_KINDS: [&str; 6] = [
    "MTG実施",
    "MTG予定",
    "MTG候補",
    "MTG取り下げ",
    "応募の報告",
    "出さない",
];
/// `_llm` の形の版 (Python の `llm_kind.VERSION`)
const LLM_VERSION: i64 = 1;

/// 件名と本文の印 (Python の `llm_kind.body_hash`)。中身が同じなら前の読みを使い回す
fn body_hash(subject: &str, text: &str) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(format!("{subject}\n{text}").as_bytes());
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// 読み直したメールに、前の読みの `_llm` を引き継ぐか (Python の `llm_kind.read_changed`。新しくは読まない)
fn kept_llm(previous_line: &str, subject: &str, text: &str) -> Option<Value> {
    let prev: Value = serde_json::from_str(previous_line).ok()?;
    let old = prev.get("_llm")?;
    let o = old.as_object()?;
    let same = o.get("hash").and_then(Value::as_str) == Some(body_hash(subject, text).as_str())
        && o.get("v").and_then(Value::as_i64) == Some(LLM_VERSION);
    same.then(|| old.clone())
}

/// MiniMax の読みの 1 件 (Python の `llm_kind._hit`)
fn llm_hit(
    kind: &str,
    date: Value,
    sent: &str,
    old: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("kind".into(), json!(kind));
    m.insert("date".into(), date);
    m.insert("basis".into(), json!("MiniMax"));
    m.insert("confidence".into(), json!("中"));
    m.insert("sent".into(), json!(sent));
    for k in ["scheduling", "resched", "zoom", "is_reply"] {
        let v = old.and_then(|o| o.get(k)).cloned().unwrap_or(json!(false));
        m.insert(k.into(), v);
    }
    m
}

/// 1 通の読みの決まりの読みを、保存済みの `_llm` の読みに置き換えた写し (Python の `llm_kind.apply_llm`)。
/// 置き換えるのは 1 通の中で決まること (種類と日付) だけ。当てられないときは `None`
fn apply_llm(sig: &Value) -> Option<Value> {
    let llm = sig.get("_llm")?.as_object()?;
    let kind = llm.get("kind")?.as_str()?;
    if !LLM_KINDS.contains(&kind) {
        return None;
    }
    // 送信時刻が分からないと日付を確かめられないので、決まりの読みのまま
    let t = parse_ts(&sv(sig, "ts"))?;
    let sent = py_iso(&t);
    let old = sig.get("_base").and_then(Value::as_object);
    let field = |k: &str| llm.get(k).cloned().unwrap_or(json!(""));
    let truthy = |v: &Value| match v {
        Value::String(s) => !s.is_empty(),
        Value::Null => false,
        Value::Bool(b) => *b,
        _ => true,
    };
    let mut out = sig.as_object()?.clone();
    out.insert("_application".into(), json!(false));
    out.insert("_resched".into(), json!(false));
    out.insert("_scheduling".into(), json!(false));
    out.insert("_previous".into(), Value::Null);
    let hit = match kind {
        "MTG実施" => Some(llm_hit("held", field("mtg_date"), &sent, old)),
        "MTG予定" => Some(llm_hit("planned", field("mtg_date"), &sent, old)),
        "MTG候補" => {
            out.insert("_scheduling".into(), json!(true));
            match old {
                Some(o) if o.get("kind").and_then(Value::as_str) == Some("candidates") => {
                    Some(o.clone())
                }
                _ => {
                    let mut h = llm_hit("candidates", Value::Null, &sent, old);
                    h.insert("candidates".into(), json!([]));
                    Some(h)
                }
            }
        }
        "MTG取り下げ" => {
            // 日時の変更で新しい日が書いてあれば、その日を予定にする (前の予定は resolve_deal が流れた日にする)
            out.insert("_resched".into(), json!(true));
            let next = field("next_planned");
            truthy(&next).then(|| llm_hit("planned", next, &sent, old))
        }
        _ => {
            out.insert("_application".into(), json!(kind == "応募の報告"));
            None
        }
    };
    let hit = hit.map_or(Value::Null, Value::Object);
    out.insert("_base".into(), hit.clone());
    out.insert("_reply".into(), hit);
    Some(Value::Object(out))
}

pub(crate) fn sv(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn head10(s: &str) -> &str {
    match s.char_indices().nth(10) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

pub(crate) fn date10(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()
}

/// 表の 1 列を読む
pub(crate) fn column<'a>(t: &'a Table, name: &str) -> impl Iterator<Item = &'a str> + 'a {
    let i = t.cols.iter().position(|c| c == name);
    t.rows
        .iter()
        .map(move |r| i.and_then(|i| r.get(i)).map(String::as_str).unwrap_or(""))
}

/// 表の行を (列名 → 値) にする
pub(crate) fn row_maps(t: &Table) -> Vec<BTreeMap<String, String>> {
    t.rows
        .iter()
        .map(|r| t.cols.iter().cloned().zip(r.iter().cloned()).collect())
        .collect()
}

/// 関所が混んで断ったら 5 秒おきに投げ直す (最大 10 分)
pub(crate) struct Hs<'a> {
    pub(crate) client: &'a HubSpotClient,
    pub(crate) requests: std::cell::Cell<u32>,
}

impl Hs<'_> {
    pub(crate) async fn retry<T, F, Fut>(&self, mut f: F) -> Result<T, HubSpotError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, HubSpotError>>,
    {
        for _ in 0..120 {
            self.requests.set(self.requests.get() + 1);
            match f().await {
                Err(HubSpotError::Busy) => tokio::time::sleep(Duration::from_secs(5)).await,
                other => return other,
            }
        }
        Err(HubSpotError::Busy)
    }

    /// 関連を全部 (ページ送り込み)。渡した ID は関連が無くても空で入る
    async fn assoc(
        &self,
        from: &str,
        to: &str,
        ids: &[String],
    ) -> Result<BTreeMap<String, BTreeSet<String>>, HubSpotError> {
        let mut out: BTreeMap<String, BTreeSet<String>> =
            ids.iter().map(|i| (i.clone(), BTreeSet::new())).collect();
        if ids.is_empty() {
            return Ok(out);
        }
        let c = self.client;
        let got = self
            .retry(|| c.batch_association_ids_complete(from, to, ids))
            .await?;
        for (k, v) in got {
            out.entry(k).or_default().extend(v);
        }
        Ok(out)
    }

    /// メールの項目を読む (足りなければ止める)
    async fn read_mails(
        &self,
        ids: &[String],
        props: &[&str],
    ) -> Result<HashMap<String, BTreeMap<String, String>>, C3Error> {
        self.read_props("emails", ids, props).await
    }

    /// 項目を ID ごとに読む
    async fn read_props(
        &self,
        object: &str,
        ids: &[String],
        props: &[&str],
    ) -> Result<HashMap<String, BTreeMap<String, String>>, C3Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let c = self.client;
        let got = self.retry(|| c.batch_read(object, ids, props)).await?;
        let mut out = HashMap::new();
        for r in got {
            let p = r
                .properties
                .into_iter()
                .map(|(k, v)| (k, v.unwrap_or_default()))
                .collect();
            out.insert(r.id, p);
        }
        Ok(out)
    }
}

/// 1 通 (読む項目だけ)
#[derive(Debug, Clone, Default)]
struct MailObj {
    subject: String,
    text: String,
    /// 案内メールの Zoom の証拠 (HTML はここで読み終え、持たない)
    evidence: Value,
    ts: String,
    direction: String,
    to: String,
    from: String,
}

impl MailObj {
    fn from(p: &BTreeMap<String, String>) -> Self {
        let g = |k: &str| p.get(k).cloned().unwrap_or_default();
        let (subject, text) = (g("hs_email_subject"), g("hs_email_text"));
        let html = p.get("hs_email_html").map(String::as_str).unwrap_or("");
        let evidence =
            ev::extract(&ev::fields("", "", "", Some((&text, html, &subject)))).to_value();
        Self {
            subject,
            text,
            evidence,
            ts: g("hs_timestamp"),
            direction: g("hs_email_direction"),
            to: g("hs_email_to_email"),
            from: g("hs_email_from_email"),
        }
    }
    fn mail(&self) -> Mail<'_> {
        Mail {
            subject: &self.subject,
            text: &self.text,
            ts: &self.ts,
            direction: &self.direction,
        }
    }
}

/// 1 通の読み (本文・URL・パスコードは持たない。Python の `history.signal`)
pub fn signal(id: &str, subject: &str, body: &str, ts: &str, direction: &str) -> Value {
    let mail = Mail {
        subject,
        text: body,
        ts,
        direction,
    };
    let c = classify(subject, body, true);
    let has_mtg = has_mtg_word(&format!("{}{}", c.core_subject, body_head(body)));
    let yesterday = parse_ts(ts).map(|s| (s.date_naive() - chrono::Duration::days(1)).to_string());
    let base = extract(&mail, Opts::default());
    let reply = if c.is_reply {
        extract(
            &mail,
            Opts {
                reply_thanks: true,
                ..Opts::default()
            },
        )
    } else {
        base.clone()
    };
    let previous = yesterday.and_then(|y| {
        let plans = [y];
        extract(
            &mail,
            Opts {
                reply_thanks: true,
                previous_thanks: true,
                planned_dates: &plans,
                ..Opts::default()
            },
        )
    });
    let previous =
        previous.filter(|p| p.get("basis").and_then(Value::as_str) == Some(PREVIOUS_BASIS));
    let times: Vec<Value> = times::mail_times(subject, body, ts, base.as_ref())
        .into_iter()
        .map(|(d, t)| json!([d, t]))
        .collect();
    let zoom_ids = ev::extract(&ev::fields(body, "", subject, None)).zoom_ids;
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    m.insert("subject".into(), json!(subject));
    m.insert("direction".into(), json!(direction));
    m.insert("ts".into(), json!(ts));
    m.insert("_signal_version".into(), json!(SIGNAL_VERSION));
    m.insert("_times".into(), Value::Array(times));
    m.insert("zoom_ids".into(), json!(zoom_ids));
    m.insert("_base".into(), base.unwrap_or(Value::Null));
    m.insert("_reply".into(), reply.unwrap_or(Value::Null));
    m.insert(
        "_application".into(),
        json!(application_report(direction, subject)),
    );
    m.insert("_previous".into(), previous.unwrap_or(Value::Null));
    m.insert("_resched".into(), json!(c.resched && has_mtg));
    m.insert("_scheduling".into(), json!(c.scheduling && has_mtg));
    Value::Object(m)
}

pub(crate) fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|x| match x {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .collect()
}

/// 前回の続きの日 (日本時間の 0 時) から今までに変わったメールの ID (Python の `search_changed`)
async fn search_changed(
    hs: &Hs<'_>,
    since: NaiveDate,
    now: DateTime<Utc>,
) -> Result<BTreeSet<String>, C3Error> {
    let mut start = jst()
        .from_local_datetime(&since.and_hms_opt(0, 0, 0).expect("時刻"))
        .single()
        .expect("日本時間")
        .with_timezone(&Utc);
    let mut out = BTreeSet::new();
    while start < now {
        let stop = (start + chrono::Duration::days(1)).min(now);
        let mut last_id: u64 = 0;
        loop {
            let body = json!({
                "filterGroups": [{"filters": [
                    {"propertyName": "hs_lastmodifieddate", "operator": "GTE", "value": start.timestamp_millis().to_string()},
                    {"propertyName": "hs_lastmodifieddate", "operator": "LT", "value": stop.timestamp_millis().to_string()},
                    {"propertyName": "hs_object_id", "operator": "GT", "value": last_id.to_string()}]}],
                "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
                "properties": [],
                "limit": SEARCH_PAGE,
            });
            let c = hs.client;
            let page = hs.retry(|| c.search("emails", body.clone())).await?;
            if page.get("errors").is_some_and(|e| !e.is_null()) {
                return Err(C3Error::Stopped("メールの検索が途中で途切れました".into()));
            }
            let results = page
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let ids: Vec<u64> = results
                .iter()
                .filter_map(|r| sv(r, "id").parse().ok())
                .collect();
            out.extend(ids.iter().map(u64::to_string));
            if results.len() < SEARCH_PAGE {
                break;
            }
            let next = ids.iter().copied().max().unwrap_or(0);
            if next <= last_id {
                return Err(C3Error::Stopped("メールの検索が進みません".into()));
            }
            last_id = next;
        }
        start = stop;
    }
    Ok(out)
}

/// 取引 → メール (取引・その担当者 (コンタクト) に付いたもの。Python の `fetch_assoc`)。
/// `shown` は前の夜のシートに出ている (取引 → メール) の組 (会社にだけ付いたメールは、この組だけ残す)
async fn fetch_assoc(
    hs: &Hs<'_>,
    deal_ids: &[String],
    starts: &HashMap<String, String>,
    today: &str,
    shown: &HashMap<String, HashSet<String>>,
) -> Result<BTreeMap<String, BTreeSet<String>>, C3Error> {
    let mut graph = hs.assoc("deals", "emails", deal_ids).await?;
    let contacts = hs.assoc("deals", "contacts", deal_ids).await?;
    let cids: Vec<String> = contacts
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let contact_mail = hs.assoc("contacts", "emails", &cids).await?;
    for (did, cs) in &contacts {
        let e = graph.entry(did.clone()).or_default();
        for c in cs {
            e.extend(contact_mail.get(c).into_iter().flatten().cloned());
        }
    }
    // 会社にだけ付いたメール (取引にもコンタクトにも付いていない) は新しく付けない (2026-12-24、Python の夜の
    // 更新と同じ)。HubSpot はドメインで会社を結ぶので、グループの別会社や別拠点のメールが付く。
    // 前の夜までに付けてシート (CS_メール履歴) に出ている組だけは、黙って消えないよう残す
    let with_shown: Vec<String> = deal_ids
        .iter()
        .filter(|d| shown.contains_key(d.as_str()))
        .cloned()
        .collect();
    let companies = hs.assoc("deals", "companies", &with_shown).await?;
    let cos: Vec<String> = companies
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let company_mail = hs.assoc("companies", "emails", &cos).await?;
    let mut extra: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (did, cs) in &companies {
        let have = graph.get(did).cloned().unwrap_or_default();
        let Some(seen) = shown.get(did.as_str()) else {
            continue;
        };
        for co in cs {
            extra.entry(did.clone()).or_default().extend(
                company_mail
                    .get(co)
                    .into_iter()
                    .flatten()
                    .filter(|m| seen.contains(m.as_str()) && !have.contains(*m))
                    .cloned(),
            );
        }
    }
    let start_of = |did: &str| starts.get(did).map(String::as_str).unwrap_or("9999");
    let pre: Vec<String> = graph
        .keys()
        .filter(|did| {
            start_of(did) > today && starts.get(did.as_str()).map(String::as_str) != Some("9999")
        })
        .cloned()
        .collect();
    let mut ids: BTreeSet<String> = extra.values().flatten().cloned().collect();
    for did in &pre {
        ids.extend(graph[did].iter().cloned());
    }
    let ids: Vec<String> = ids.into_iter().collect();
    let mut sent: HashMap<String, String> = HashMap::new();
    for chunk in ids.chunks(100) {
        for (id, p) in hs.read_mails(chunk, &["hs_timestamp"]).await? {
            sent.insert(id, p.get("hs_timestamp").cloned().unwrap_or_default());
        }
    }
    let sent10 = |m: &str| {
        sent.get(m)
            .map(|s| head10(s).to_string())
            .unwrap_or_default()
    };
    for did in &pre {
        let floor = date10(start_of(did))
            .map(|d| (d - chrono::Duration::days(60)).to_string())
            .unwrap_or_default();
        let kept: BTreeSet<String> = graph[did]
            .iter()
            .filter(|m| sent10(m) >= floor)
            .cloned()
            .collect();
        graph.insert(did.clone(), kept);
    }
    for (did, mids) in &extra {
        let st = start_of(did).to_string();
        let add: Vec<String> = mids.iter().filter(|m| sent10(m) >= st).cloned().collect();
        graph.entry(did.clone()).or_default().extend(add);
    }
    Ok(graph)
}

/// 本文を 50 通ずつ 4 本並べて読む
async fn read_bodies(hs: &Hs<'_>, ids: &[String]) -> Result<Vec<(String, MailObj)>, C3Error> {
    let chunks: Vec<Vec<String>> = ids.chunks(50).map(<[String]>::to_vec).collect();
    let results: Vec<Result<Vec<(String, MailObj)>, C3Error>> = futures::stream::iter(chunks)
        .map(|chunk| async move {
            let got = hs.read_mails(&chunk, &MAIL_PROPS).await?;
            if got.len() != chunk.len() || chunk.iter().any(|c| !got.contains_key(c)) {
                return Err(C3Error::Stopped("メールの一括取得が不完全です".into()));
            }
            Ok(chunk
                .iter()
                .map(|c| (c.clone(), MailObj::from(&got[c])))
                .collect())
        })
        .buffered(4)
        .collect()
        .await;
    let mut out = Vec::new();
    for r in results {
        out.extend(r?);
    }
    Ok(out)
}

/// 番号のメールの再付けで読む件名・本文の頭・宛先 (Python の `repoint_rows` の 1 行)
fn repoint_row(id: &str, m: &MailObj) -> Value {
    json!({"id": id, "subject": m.subject, "text": m.text.chars().take(REPOINT_TEXT).collect::<String>(),
           "to": m.to, "from": m.from})
}

/// 取引のメールから読みを選ぶ (Python の `extract_deal`)
fn extract_deal<'a>(ms: &[&'a Sig], reply: bool, previous: bool) -> Vec<(&'a Sig, Value)> {
    let parse = |t: &Option<Box<str>>| {
        t.as_deref()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
    };
    let keys: Vec<Option<Value>> = ms
        .iter()
        .map(|m| parse(if reply { &m.reply } else { &m.base }))
        .collect();
    let rows: Vec<&Value> = keys.iter().flatten().collect();
    let plans = strs(resolve_deal(&rows).get("planned_dates"));
    let mut out = Vec::new();
    for (m, key) in ms.iter().zip(keys.iter()) {
        let mut r = key.clone();
        if r.is_none() && previous {
            if let Some(p) = parse(&m.previous) {
                let is_reply = p.get("is_reply").and_then(Value::as_bool).unwrap_or(false);
                if reply || !is_reply {
                    if let Some(sent) = parse_ts(&m.ts).map(|s| s.date_naive()) {
                        let eligible = plans.iter().filter(|d| {
                            date10(d).is_some_and(|d| {
                                let n = (sent - d).num_days();
                                0 < n && n <= 7
                            })
                        });
                        if let Some(best) = eligible.max() {
                            let mut v = p;
                            v["date"] = json!(best);
                            r = Some(v);
                        }
                    }
                }
            }
        }
        if let Some(r) = r {
            out.push((*m, r));
        }
    }
    out
}

/// 実施日の読みと Zoom の事実の突き合わせ (Python の `agreement`)
fn agreement(
    rows: &[(String, String)],
    truth: &HashMap<String, BTreeSet<String>>,
    r: &Resolver,
) -> (usize, usize, Option<f64>) {
    let eligible: BTreeSet<&(String, String)> = rows
        .iter()
        .filter(|(d, day)| {
            truth.get(d).is_some_and(|t| !t.is_empty())
                && r.deal(d).is_some_and(|x| x.in_force(day))
        })
        .collect();
    let matched = eligible
        .iter()
        .filter(|(d, day)| {
            let Some(a) = date10(day) else { return false };
            truth[d]
                .iter()
                .any(|t| date10(t).is_some_and(|b| (a - b).num_days().abs() <= 1))
        })
        .count();
    let total = eligible.len();
    (
        matched,
        total,
        (total > 0).then(|| matched as f64 / total as f64),
    )
}

/// 共有の部屋・番号の会議 1 つの読み取り結果
struct MeetingRead {
    held: Vec<zcache::Held>,
    recording: zcache::Entry,
    shared_rows: Vec<(String, String, Option<Vec<Part>>)>,
}

/// C3 を作る (書かない)。`deals_table` は同じ回の C1 の `CS_取引`。`previous` には `CS_日次状態`・`CS_MTG`・
/// 3 つの表の前回の中身が要る。`since` は前回の続きの日 (C2 と同じ)
#[allow(clippy::too_many_arguments)]
pub async fn build_c3(
    client: &HubSpotClient,
    zoom: &ZoomClient,
    deals_table: &Table,
    previous: &Previous,
    since: NaiveDate,
    now: DateTime<Utc>,
    internal_domains: Vec<String>,
    ledger: &[Value],
    // C6: MiniMax でメールの種類と日付を新しく読む (無ければ前の夜の読みを引き継ぐだけ)
    mm: Option<&crate::consulting_sync::ai::MiniMax>,
    // 新しく読むメールの締め切り (読めなかったメールは過去分の読み取りに回る)
    mail_stops: llm::Stops,
) -> Result<C3Outcome, C3Error> {
    let started = Instant::now();
    let hs = Hs {
        client,
        requests: std::cell::Cell::new(0),
    };
    let mut out = C3Outcome {
        since: since.to_string(),
        ..Default::default()
    };
    if internal_domains.is_empty() {
        return Err(C3Error::Stopped(
            "社内のドメイン (CONSULTING_INTERNAL_DOMAINS) がありません".into(),
        ));
    }
    let arts = previous_artifacts(previous).map_err(C3Error::Stopped)?;
    let empty = Table::default();
    let prev = |n: &str| previous.tables.get(n).unwrap_or(&empty);
    for n in [TAB_HISTORY, TAB_MAIL_DATES, TAB_ZOOM, "CS_MTG"] {
        if !previous.tables.contains_key(n) {
            return Err(C3Error::Stopped(format!("{n}: 前回の表を読めていません")));
        }
    }
    let deals = deals_from(deals_table);
    if deals.is_empty() {
        return Err(C3Error::Stopped("取引の表がありません".into()));
    }
    let today = now.with_timezone(&jst()).date_naive();
    let today_s = today.to_string();

    super::mark("c3.delta");
    // ---------------------------------------------------------------- nightly_delta
    let old_graph: BTreeMap<String, Vec<String>> = arts
        .get(A_GRAPH)
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(|_| C3Error::Stopped("deal_email_map.json が読めません".into()))?
        .unwrap_or_default();
    let read_retry: Value = arts
        .get(A_READ_RETRY)
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(|_| C3Error::Stopped("read_retry.json が読めません".into()))?
        .unwrap_or(Value::Null);
    let retry_pending: BTreeSet<String> = read_retry
        .get("pending")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let live: Vec<&resolver::Deal> = deals
        .iter()
        .filter(|d| {
            if DONE_STAGES.contains(&d.stage.as_str()) {
                return false;
            }
            let (s, e) = (date10(&d.start), date10(&d.end));
            matches!((s, e), (Some(s), Some(e)) if s <= today && today <= e)
                || matches!(s, Some(s) if today < s)
        })
        .collect();
    let live_ids: HashSet<&str> = live.iter().map(|d| d.id.as_str()).collect();
    let mut known: HashSet<String> = old_graph.keys().cloned().collect();
    for n in [TAB_HISTORY, TAB_MAIL_DATES] {
        known.extend(
            column(prev(n), "deal_id")
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        );
    }
    known.extend(retry_pending.iter().cloned());
    let valid: BTreeSet<String> = deals
        .iter()
        .filter(|d| live_ids.contains(d.id.as_str()) || known.contains(&d.id))
        .map(|d| d.id.clone())
        .collect();
    let starts: HashMap<String, String> = deals
        .iter()
        .map(|d| {
            (
                d.id.clone(),
                if d.start.is_empty() {
                    "9999".to_string()
                } else {
                    head10(&d.start).to_string()
                },
            )
        })
        .collect();
    let changed = search_changed(&hs, since, now).await?;
    let valid_v: Vec<String> = valid.iter().cloned().collect();
    // 前の夜のシートに出ている (取引 → メール) の組
    let mut shown: HashMap<String, HashSet<String>> = HashMap::new();
    {
        let t = prev(TAB_HISTORY);
        let (di, mi) = (
            t.cols.iter().position(|c| c == "deal_id"),
            t.cols.iter().position(|c| c == "mail_id"),
        );
        if let (Some(di), Some(mi)) = (di, mi) {
            for r in &t.rows {
                if let (Some(d), Some(m)) = (r.get(di), r.get(mi)) {
                    shown.entry(d.clone()).or_default().insert(m.clone());
                }
            }
        }
    }
    let mut graph = fetch_assoc(&hs, &valid_v, &starts, &today_s, &shown).await?;
    drop(shown);
    drop_excluded(previous, &mut graph)?;
    let own = own_mail_deals(&std::env::var(OWN_MAIL_DEALS_ENV).unwrap_or_default())?;
    let (cut, unknown) = drop_other_companies(&hs, &own, &internal_domains, &mut graph).await?;
    if !own.is_empty() {
        out.stats
            .insert("他社あてで外したメール".into(), cut.to_string());
    }
    if unknown > 0 {
        out.warnings.push(format!(
            "{OWN_MAIL_DEALS_ENV} の取引のうち {unknown} 件は、担当者のアドレスも会社のドメインも無いので、メールを外していません"
        ));
    }
    let mut newly: BTreeSet<String> = BTreeSet::new();
    for (did, mids) in &graph {
        let old: HashSet<&String> = old_graph.get(did).into_iter().flatten().collect();
        newly.extend(mids.iter().filter(|m| !old.contains(m)).cloned());
    }
    let backlog: BTreeSet<String> = arts
        .get(A_BACKLOG)
        .map(|s| serde_json::from_str::<Vec<String>>(&s))
        .transpose()
        .map_err(|_| C3Error::Stopped("nightly_body_backlog.json が読めません".into()))?
        .unwrap_or_default()
        .into_iter()
        .collect();
    let available: BTreeSet<String> = graph.values().flatten().cloned().collect();
    let wanted: Vec<String> = changed.intersection(&available).cloned().collect();
    let mut objects: Vec<(String, MailObj)> = read_bodies(&hs, &wanted).await?;
    let version: i64 = arts
        .get(A_EVIDENCE_VERSION)
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    if !arts.contains(A_EVIDENCE) || version != ZOOM_EVIDENCE_VERSION {
        newly.extend(available.iter().cloned());
    }
    let retry_mails: BTreeSet<String> = retry_pending
        .iter()
        .flat_map(|d| graph.get(d).into_iter().flatten())
        .filter(|m| backlog.contains(*m))
        .cloned()
        .collect();
    let have: HashSet<String> = objects.iter().map(|o| o.0.clone()).collect();
    let mut pending: Vec<String> = newly
        .union(&backlog)
        .chain(retry_mails.iter())
        .filter(|m| available.contains(*m) && !have.contains(*m))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let limit: usize = std::env::var("CONSULTING_MAIL_BODY_LIMIT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200_000);
    pending.sort_by_key(|m| (!retry_mails.contains(m), m.clone()));
    let missing: Vec<String> = pending.iter().take(limit).cloned().collect();
    objects.extend(read_bodies(&hs, &missing).await?);
    let object_ids: Vec<String> = objects.iter().map(|o| o.0.clone()).collect();
    let object_set: HashSet<&str> = object_ids.iter().map(String::as_str).collect();
    let mut links = hs.assoc("emails", "deals", &object_ids).await?;
    for (did, mids) in &graph {
        for m in mids {
            if object_set.contains(m.as_str()) {
                links.entry(m.clone()).or_default().insert(did.clone());
            }
        }
    }
    for ds in links.values_mut() {
        ds.retain(|d| valid.contains(d));
    }
    out.stats
        .insert("変わったメール".into(), changed.len().to_string());
    out.stats
        .insert("本文を読んだメール".into(), objects.len().to_string());
    out.stats
        .insert("追っている取引".into(), valid.len().to_string());

    super::mark("c3.signals");
    // ここから Zoom の段までは待たずに続き、前の控えを読んで 0.3GB 近く増える
    near_limit_or_stop(300)?;
    // 1 通ごとの読み (前回の並びのまま。読み直したものは置き換え、無かったものは末尾)
    let mut sig_order: Vec<String> = Vec::new();
    let mut signals: HashMap<String, Sig> = HashMap::new();
    let llm = llm_enabled();
    let mut prev_llm = 0usize;
    let prev_signals = arts.contains(A_SIGNALS);
    jsonl_each(arts.get(A_SIGNALS), |v| {
        let s = Sig::new(&v, llm);
        prev_llm += usize::from(s.has_llm);
        let id = s.id.clone();
        if signals.insert(id.clone(), s).is_none() {
            sig_order.push(id);
        }
    })
    .map_err(C3Error::Stopped)?;
    super::mark("c3.signals.file");
    // 前の夜の読みと中身が違うメールを MiniMax で新しく読む (C6。Python の `llm_kind.read_changed`)
    let mut fresh: HashMap<String, Value> = HashMap::new();
    if let (true, Some(mm)) = (llm, mm) {
        let todo: Vec<llm::Mail> = objects
            .iter()
            .filter(|(mid, o)| {
                available.contains(mid)
                    && signals
                        .get(mid)
                        .and_then(|p| kept_llm(&p.line, &o.subject, &o.text))
                        .is_none()
            })
            .take(llm::night_limit())
            .map(|(mid, o)| llm::Mail {
                id: mid,
                subject: &o.subject,
                text: &o.text,
                ts: &o.ts,
                direction: &o.direction,
            })
            .collect();
        super::mark("c3.llm");
        let r = llm::read_changed(mm, &todo, llm::WORKERS, mail_stops).await;
        if let Some(why) = &r.stopped {
            tracing::warn!(reason = %why, read = r.got.len(), todo = todo.len(), "consulting sync: メールの読み取りを途中で止めました (残りは過去分として後で読みます)");
        }
        fresh = r.got.into_iter().collect();
        out.stats.insert(
            "メールの種類を新しく読んだメール".into(),
            format!("{} / {}", fresh.len(), todo.len()),
        );
    }
    for (mid, o) in &objects {
        let mut s = signal(mid, &o.subject, &o.text, &o.ts, &o.direction);
        // 中身が同じなら前の夜の MiniMax の読みを引き継ぎ、違えばこの夜に読んだもの (Python は追っているメールだけ)
        if llm && available.contains(mid) {
            let kept = signals
                .get(mid)
                .and_then(|p| kept_llm(&p.line, &o.subject, &o.text))
                .or_else(|| fresh.remove(mid));
            if let (Some(k), Some(m)) = (kept, s.as_object_mut()) {
                m.insert("_llm".into(), k);
            }
        }
        let sig = Sig::new(&s, llm);
        out.changed_signals.insert(mid.clone(), s);
        if signals.insert(mid.clone(), sig).is_none() {
            sig_order.push(mid.clone());
        }
    }
    sig_order.retain(|m| available.contains(m));
    super::mark("c3.repoint");
    // 番号のメールの件名・本文の頭
    // 1 行の文字のまま持ち、使うときに読む (JSON の値のまま持つと、控えの文字の倍近くになる)
    // 行の文字は手元の一時ファイルに置き、位置だけを持つ (控えは 50MB を超える)
    let mut repoint = super::state::LineStore::new();
    jsonl_each(arts.get(A_REPOINT), |v| {
        repoint.insert(sv(&v, "id"), &v.to_string());
    })
    .map_err(C3Error::Stopped)?;
    super::mark("c3.repoint.file");
    for (mid, o) in &objects {
        repoint.remove(mid);
        if !signals[mid].zoom_ids.is_empty() {
            repoint.insert(mid.clone(), &repoint_row(mid, o).to_string());
        }
    }
    repoint.retain(|m| available.contains(m));
    super::mark("c3.hits");
    // メールの実施日・予定日の読み (取引ごと)
    let mut hits: Vec<Value> = jsonl(arts.get(A_HITS))
        .map_err(C3Error::Stopped)?
        .into_iter()
        .filter(|r| {
            let (m, d) = (sv(r, "mail_id"), sv(r, "deal_id"));
            graph.get(&d).is_some_and(|ms| ms.contains(&m)) && !object_set.contains(m.as_str())
        })
        .collect();
    for (mid, o) in &objects {
        if let Some(hit) = extract(&o.mail(), Opts::default()) {
            for did in links.get(mid).into_iter().flatten() {
                let mut h = hit.clone();
                h["deal_id"] = json!(did);
                h["mail_id"] = json!(mid);
                hits.push(h);
            }
        }
    }
    super::mark("c3.next");
    // 次の夜へ (件名・向きは残さない。Python と同じ)
    let backlog_next: BTreeSet<&String> = pending
        .iter()
        .filter(|m| !object_set.contains(m.as_str()))
        .collect();
    let hits_next: Vec<Value> = hits
        .iter()
        .map(|h| {
            let mut h = h.clone();
            if let Some(m) = h.as_object_mut() {
                m.remove("subject");
                m.remove("direction");
            }
            h
        })
        .collect();
    let now_llm = sig_order.iter().filter(|m| signals[*m].has_llm).count();
    // まだ MiniMax で読んでいないメール (CS_メタ の「要約の積み残し」)
    out.mail_backlog = sig_order
        .iter()
        .filter(|m| !signals[*m].llm_current)
        .count();
    out.artifacts.insert(
        A_SIGNALS.into(),
        sig_order
            .iter()
            .flat_map(|m| [&*signals[m].line, "\n"])
            .collect::<String>(),
    );
    super::mark("c3.next.signals_out");
    // 1 通ごとの行の文字は次の夜のファイルに書いたので、もう要らない
    for sig in signals.values_mut() {
        sig.line = Box::default();
    }
    out.artifacts.insert(
        A_REPOINT.into(),
        repoint.joined().ok_or_else(|| {
            C3Error::Stopped("番号のメールの控えを一時ファイルから読めません".into())
        })?,
    );
    super::mark("c3.next.repoint_out");
    out.artifacts
        .insert(A_HITS.into(), super::state::lines(hits_next.iter()));
    drop(hits_next);
    out.artifacts
        .insert(A_BACKLOG.into(), json!(backlog_next).to_string());
    super::mark("c3.next.hits_out");
    let mut grouped: HashMap<String, Vec<&Value>> = HashMap::new();
    for h in &hits {
        grouped.entry(sv(h, "deal_id")).or_default().push(h);
    }
    let mtg_dates: HashMap<String, BTreeSet<String>> = valid
        .iter()
        .map(|d| {
            let rows = grouped.get(d).cloned().unwrap_or_default();
            (
                d.clone(),
                strs(resolve_deal(&rows).get("mtg_dates"))
                    .into_iter()
                    .collect(),
            )
        })
        .collect();
    // 使い終わった読みは手放す (メールの数に比例して大きい)
    drop(grouped);
    drop(hits);
    super::mark("c3.evidence");
    // 案内メールの Zoom の証拠 (Python の `link_zero.update_mail_evidence`)
    {
        let mut order: Vec<String> = Vec::new();
        let mut rows: HashMap<String, Value> = HashMap::new();
        for v in jsonl(arts.get(A_EVIDENCE)).map_err(C3Error::Stopped)? {
            let id = sv(&v, "id");
            if rows.insert(id.clone(), v).is_none() {
                order.push(id);
            }
        }
        for (mid, o) in &objects {
            let mut v = json!({"id": mid});
            if let (Some(m), Value::Object(x)) = (v.as_object_mut(), o.evidence.clone()) {
                m.extend(x);
            }
            if rows.insert(mid.clone(), v).is_none() {
                order.push(mid.clone());
            }
        }
        out.zoom_evidence = order
            .iter()
            .filter(|m| available.contains(*m))
            .map(|m| rows.remove(m).expect("行"))
            .filter(|r| {
                !strs(r.get("zoom_ids")).is_empty()
                    || r.get("zoom_like").and_then(Value::as_bool).unwrap_or(false)
            })
            .collect();
        out.stats.insert(
            "Zoom の証拠のあるメール".into(),
            out.zoom_evidence.len().to_string(),
        );
    }
    let hs_after_delta = hs.requests.get();
    // 本文を読んだメール (本文と HTML) はここまでで使い終わる
    drop(objects);

    super::mark("c3.shared_room");
    // ---------------------------------------------------------------- shared_room
    let owners = collect_owners(&hs).await?;
    let all_ids: Vec<String> = deals
        .iter()
        .map(|d| d.id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let contacts = collect_contacts(&hs, &all_ids).await?;
    let (pmis, pmi_requests) = collect_pmis(zoom).await.map_err(C3Error::Zoom)?;

    super::mark("c3.history");
    // ---------------------------------------------------------------- history
    let mails: Vec<&Sig> = sig_order.iter().map(|m| &signals[m]).collect();
    let mut reverse: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for (did, mids) in &graph {
        for m in mids {
            reverse.entry(m.as_str()).or_default().insert(did.clone());
        }
    }
    let mut index: HashMap<String, BTreeSet<String>> = HashMap::new();
    for m in &mails {
        let id = m.id.clone();
        let mut found = ev::extract(&ev::fields("", "", &m.subject, None)).zoom_ids;
        found.extend(m.zoom_ids.iter().cloned());
        for value in found {
            if let Some(mid) = ev::meeting_id(&value) {
                index
                    .entry(mid)
                    .or_default()
                    .extend(reverse.get(id.as_str()).into_iter().flatten().cloned());
            }
        }
    }
    index.retain(|_, v| !v.is_empty());
    super::mark("c3.history.index");
    // 会議番号の索引は Resolver に移し、以後は r.mail を読む (写しを持たない)
    let mut r = Resolver::new(deals.clone(), index);
    super::mark("c3.history.resolver");
    let dir = Directory::new(&owners, contacts, internal_domains);
    let pmi_set: HashSet<String> = pmis.keys().cloned().collect();
    r.shared = shared_numbers(&r, &pmi_set);
    let by_id: HashMap<String, &Sig> = mails.iter().map(|m| (m.id.clone(), *m)).collect();
    let mut times: HashMap<String, BTreeSet<(String, i64)>> = HashMap::new();
    for (did, mids) in &graph {
        let mut got = BTreeSet::new();
        for m in mids {
            if let Some(sig) = by_id.get(m) {
                got.extend(sig.times.iter().cloned());
            }
        }
        if !got.is_empty() {
            times.insert(did.clone(), got);
        }
    }
    let recent = now - chrono::Duration::days(60);
    let mut hot: HashSet<String> = r.shared.keys().cloned().collect();
    for m in &mails {
        if parse_ts(&m.ts).is_some_and(|t| t > recent) {
            hot.extend(m.zoom_ids.iter().cloned());
        }
    }
    super::mark("c3.history.before_cache");
    let mut cache = ZoomCache::load(
        zoom,
        arts.get(A_ZOOM_CACHE).as_deref(),
        arts.get(A_ZOOM_CACHE_DATE).as_deref(),
        now,
        today,
    )
    .map_err(C3Error::Stopped)?;
    super::mark("c3.history.cache_loaded");
    cache.hot = hot;
    let cached_before = cache.data.borrow().len();
    let mut mids: Vec<String> = r.mail.keys().cloned().collect();
    mids.sort();
    let r_ref = &r;
    let cache_ref = &cache;
    let mut stream = futures::stream::iter(mids.clone())
        .map(|mid| async move {
            if r_ref.shared.contains_key(&mid) {
                let inst = cache_ref
                    .fetch(&format!("/past_meetings/{mid}/instances"))
                    .await?;
                let mut rows = Vec::new();
                for item in inst
                    .body
                    .get("meetings")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(start) = parse_ts(&sv(item, "start_time")) {
                        let uuid = sv(item, "uuid");
                        let parts = topic::fetch_participants(cache_ref, &uuid).await?;
                        rows.push((uuid, py_iso(&start), parts));
                    }
                }
                let recording = cache_ref
                    .fetch(&format!("/meetings/{mid}/recordings"))
                    .await?;
                return Ok::<_, String>((
                    mid,
                    MeetingRead {
                        held: Vec::new(),
                        recording,
                        shared_rows: rows,
                    },
                ));
            }
            let eligible =
                |uuid: &str, start: &str| r_ref.assign(&mid, uuid, start, "", true).is_some();
            let (held, recording) = cache_ref.meeting(&mid, &eligible).await?;
            Ok((
                mid.clone(),
                MeetingRead {
                    held,
                    recording,
                    shared_rows: Vec::new(),
                },
            ))
        })
        .buffered(6);
    let mut facts: Vec<Fact> = Vec::new();
    super::mark("c3.recordings");
    // (取引, 開始, uuid, 件名, 会議番号)
    let mut recordings: Vec<(String, String, String, String, String)> = Vec::new();
    let mut decisions = Vec::new();
    while let Some(got) = stream.next().await {
        let (mid, read) = got.map_err(C3Error::Zoom)?;
        let mut wanted: BTreeMap<String, resolver::Decision> = BTreeMap::new();
        for (uuid, start, parts) in &read.shared_rows {
            let d = match parts {
                None => resolver::Decision::new(
                    uuid,
                    &mid,
                    start,
                    "no_evidence",
                    "参加者を取得できない",
                ),
                Some(p) => {
                    let mut d = decide(&mid, uuid, start, p, r_ref, &dir, &mtg_dates, &times);
                    settle(&mut d, r_ref);
                    d
                }
            };
            if d.status == "linked" {
                wanted.insert(uuid.clone(), d.clone());
            }
            decisions.push(d);
        }
        if !wanted.is_empty() {
            let keep = |uuid: &str, _: &str| wanted.contains_key(uuid);
            let (rows, _) = cache_ref
                .meeting(&mid, &keep)
                .await
                .map_err(C3Error::Zoom)?;
            for row in rows {
                let d = &wanted[&row.uuid];
                let p = d.deal.as_ref().expect("linked");
                facts.push(Fact {
                    deal_id: r_ref.deals[p.deal].id.clone(),
                    date: row.start_jst.get(..10).unwrap_or("").to_string(),
                    certainty: if d.basis == "D" {
                        resolver::TIME_LABEL
                    } else {
                        resolver::SHARED_LABEL
                    }
                    .to_string(),
                    zoom_meeting_id: mid.clone(),
                    start_jst: row.start_jst.clone(),
                    end_jst: row.end_jst.clone(),
                    uuid: row.uuid.clone(),
                    period: p.period.to_string(),
                });
            }
        }
        for row in &read.held {
            if let Some(p) = r_ref.assign(&mid, &row.uuid, &row.start_jst, &row.topic, true) {
                facts.push(Fact {
                    deal_id: r_ref.deals[p.deal].id.clone(),
                    date: row.start_jst.get(..10).unwrap_or("").to_string(),
                    certainty: NUMBER_LABEL.to_string(),
                    zoom_meeting_id: mid.clone(),
                    start_jst: row.start_jst.clone(),
                    end_jst: row.end_jst.clone(),
                    uuid: row.uuid.clone(),
                    period: p.period.to_string(),
                });
            }
        }
        let rec = &read.recording;
        if rec.status == 200 && !sv(&rec.body, "uuid").is_empty() {
            if let Some(start) = parse_ts(&sv(&rec.body, "start_time")) {
                let start = py_iso(&start);
                if let Some(p) = r_ref.assign(
                    &mid,
                    &sv(&rec.body, "uuid"),
                    &start,
                    &sv(&rec.body, "topic"),
                    false,
                ) {
                    recordings.push((
                        r_ref.deals[p.deal].id.clone(),
                        start,
                        sv(&rec.body, "uuid"),
                        sv(&rec.body, "topic"),
                        mid.clone(),
                    ));
                }
            }
        }
    }
    drop(stream);

    super::mark("c3.topic");
    // 件名の会社名で付ける (番号が届かない会議)
    // 会議番号 → その番号のメール。件名・本文は写さず、使うときに控えの行から読む
    let mut number_ids: HashMap<String, BTreeSet<String>> = HashMap::new();
    for m in &mails {
        for z in &m.zoom_ids {
            number_ids
                .entry(z.clone())
                .or_default()
                .insert(m.id.clone());
        }
    }
    let mails_for_mid = |mid: &str| -> Vec<RepointMail> {
        number_ids
            .get(mid)
            .into_iter()
            .flatten()
            .filter_map(|i| repoint.get(i))
            .map(|line| {
                let x: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                RepointMail {
                    subject: sv(&x, "subject"),
                    text: sv(&x, "text"),
                    to: sv(&x, "to"),
                    from: sv(&x, "from"),
                }
            })
            .collect()
    };
    let topic_out = topic::run(
        cache_ref,
        r_ref,
        &dir,
        &owners,
        &facts,
        today,
        &mails_for_mid,
    )
    .await
    .map_err(C3Error::Zoom)?;
    if repoint.broken() {
        return Err(C3Error::Stopped(
            "番号のメールの控えを一時ファイルから読めません".into(),
        ));
    }
    drop(repoint);
    // Zoom はこのあと呼ばないので、控えはここで次の夜のファイルに書いて手放す
    out.stats.insert(
        "Zoom の控え (前→後)".into(),
        format!("{cached_before}→{}", cache.data.borrow().len()),
    );
    out.stats.insert(
        "Zoom の呼び出し (種類別)".into(),
        format!("{:?}", cache.calls.borrow()),
    );
    let cache_requests = *cache.requests.borrow();
    out.artifacts
        .insert(A_ZOOM_CACHE.into(), cache.to_json_string());
    drop(cache);

    super::mark("c3.choose");
    // ここから終わりまでは待たずに続き、3 つの表と次の夜のファイルを作って 0.15GB 近く増える
    near_limit_or_stop(150)?;
    // 実施日の読みの選び方 (Zoom の事実と ±1 日で合う割合が下がらないもの)
    let mut truth: HashMap<String, BTreeSet<String>> = HashMap::new();
    for f in facts
        .iter()
        .filter(|f| f.period == "契約期間内" && f.certainty == NUMBER_LABEL)
    {
        truth
            .entry(f.deal_id.clone())
            .or_default()
            .insert(head10(&f.start_jst).to_string());
    }
    for (d, s, _, _, _) in &recordings {
        truth
            .entry(d.clone())
            .or_default()
            .insert(head10(s).to_string());
    }
    let mtg = prev("CS_MTG");
    for (d, day) in column(mtg, "deal_id").zip(column(mtg, "開催日")) {
        if !d.is_empty() {
            truth
                .entry(d.to_string())
                .or_default()
                .insert(head10(day).to_string());
        }
    }
    for days in truth.values_mut() {
        days.retain(|d| parse_ts(d).is_some());
    }
    let groups: Vec<(String, Vec<&Sig>)> = graph
        .iter()
        .map(|(d, ids)| {
            (
                d.clone(),
                ids.iter().filter_map(|i| by_id.get(i).copied()).collect(),
            )
        })
        .collect();
    let variants = [
        ("before", false, false),
        ("reply", true, false),
        ("previous", false, true),
        ("both", true, true),
    ];
    // 読み方ごとの読みは合う割合を数えたら手放し、選んだ読み方だけを作り直す
    // (4 通りを全部持つと、メールの数に比例して 0.1GB を超える)
    let extract_all = |reply: bool, previous: bool| -> HashMap<String, Vec<(&Sig, Value)>> {
        groups
            .iter()
            .map(|(d, ms)| (d.clone(), extract_deal(ms, reply, previous)))
            .collect()
    };
    let mut rates: HashMap<&str, (usize, usize, Option<f64>)> = HashMap::new();
    for (name, reply, previous) in variants {
        let hits = extract_all(reply, previous);
        let rows: Vec<(String, String)> = hits
            .iter()
            .flat_map(|(d, rs)| {
                rs.iter()
                    .filter(|(_, r)| sv(r, "kind") == "held")
                    .map(move |(_, r)| (d.clone(), sv(r, "date")))
            })
            .collect();
        rates.insert(name, agreement(&rows, &truth, r_ref));
    }
    let base = rates["before"].2;
    let mut accepted: Vec<&str> = ["reply", "previous", "both"]
        .into_iter()
        .filter(|n| matches!((base, rates[n].2), (Some(b), Some(x)) if x >= b))
        .collect();
    if accepted.contains(&"both")
        && !(accepted.contains(&"reply") && accepted.contains(&"previous"))
    {
        accepted.retain(|n| *n != "both");
    }
    let mut selected = "before";
    for n in &accepted {
        if selected == "before" || rates[n].1 > rates[selected].1 {
            selected = n;
        }
    }
    out.stats.insert("選んだ読み方".into(), selected.into());
    let (_, sel_reply, sel_previous) = variants
        .iter()
        .copied()
        .find(|(n, _, _)| *n == selected)
        .expect("読み方");
    let hits_selected = extract_all(sel_reply, sel_previous);
    let hits = &hits_selected;

    super::mark("c3.tables");
    // 3 つの表
    let mut fact_by: HashMap<(String, String), Vec<&Fact>> = HashMap::new();
    for f in &facts {
        fact_by
            .entry((f.deal_id.clone(), f.zoom_meeting_id.clone()))
            .or_default()
            .push(f);
    }
    let mut history: Vec<Vec<(&'static str, String)>> = Vec::new();
    let no_kind_since =
        std::env::var(NO_KIND_SINCE_ENV).unwrap_or_else(|_| NO_KIND_SINCE.to_string());
    let mut date_rows: Vec<Vec<(&'static str, String)>> = Vec::new();
    for (d, ms) in &groups {
        let chosen: HashMap<&str, &Value> =
            hits[d].iter().map(|(m, r)| (m.id.as_str(), r)).collect();
        let mut chosen_rows: Vec<&Value> = Vec::new();
        let mut seen_ids = HashSet::new();
        for (m, r) in hits[d].iter().rev() {
            if seen_ids.insert(m.id.as_str()) {
                chosen_rows.push(r);
            }
        }
        chosen_rows.reverse();
        let resolved = resolve_deal(&chosen_rows);
        for (kind, key) in [
            ("実施", "held_dates"),
            ("予定", "planned_dates"),
            ("取り下げ", "dropped_planned"),
            ("候補", "candidate_dates"),
        ] {
            for day in strs(resolved.get(key)) {
                date_rows.push(vec![
                    ("deal_id", d.clone()),
                    ("date", day),
                    ("kind", kind.to_string()),
                    ("source", "mail".to_string()),
                    ("certainty", MAIL_DATE_CERTAINTY.to_string()),
                ]);
            }
        }
        let dropped = strs(resolved.get("dropped_planned"));
        for m in ms {
            let ids = &m.zoom_ids;
            let sent = parse_ts(&m.ts);
            let r = chosen.get(m.id.as_str()).copied();
            let application = m.application;
            let mut kind = String::new();
            if application {
                kind = "応募の報告".into();
            } else if let Some(r) = r {
                kind = match sv(r, "kind").as_str() {
                    "held" => "MTG実施",
                    "planned" => "MTG予定",
                    "candidates" => "MTG候補",
                    _ => "",
                }
                .into();
                if sv(r, "kind") == "planned" && dropped.contains(&sv(r, "date")) {
                    kind = "MTG取り下げ".into();
                }
            }
            if !application && m.resched {
                kind = "MTG取り下げ".into();
            } else if kind.is_empty() && m.scheduling {
                kind = "MTG候補".into();
            }
            let kind = kind_or_none(kind, sent.as_ref(), &no_kind_since);
            if kind.is_empty() {
                continue;
            }
            let day = match r.map(|r| sv(r, "date")).filter(|s| !s.is_empty()) {
                Some(x) => x,
                None => sent.map(|s| s.date_naive().to_string()).unwrap_or_default(),
            };
            let starts: BTreeSet<String> = ids
                .iter()
                .flat_map(|z| fact_by.get(&(d.clone(), z.clone())).into_iter().flatten())
                .filter(|f| f.date == day)
                .map(|f| f.start_jst.clone())
                .collect();
            history.push(vec![
                ("deal_id", d.clone()),
                (
                    "送信日時（JST）",
                    sent.map(|s| py_iso(&s)).unwrap_or_default(),
                ),
                (
                    "向き",
                    if m.direction == "EMAIL" {
                        "送った"
                    } else {
                        "受けた"
                    }
                    .to_string(),
                ),
                ("件名", m.subject.clone()),
                ("種類", kind),
                ("zoom_meeting_id", ids.join(",")),
                (
                    "zoom_held",
                    starts.into_iter().collect::<Vec<_>>().join(","),
                ),
                ("mail_id", m.id.clone()),
            ]);
        }
    }
    let mut final_facts: Vec<Fact> = facts
        .iter()
        .map(|f| match topic_out.repointed.get(&f.uuid) {
            Some((deal, period)) => Fact {
                deal_id: deal.clone(),
                period: period.to_string(),
                certainty: TOPIC_LABEL.to_string(),
                ..f.clone()
            },
            None => f.clone(),
        })
        .collect();
    final_facts.extend(topic_out.rows.iter().cloned());
    let mut seen: HashSet<(String, String)> = HashSet::new();
    final_facts.retain(|f| seen.insert((f.deal_id.clone(), f.uuid.clone())));
    let have_uuid: HashSet<String> = final_facts.iter().map(|f| f.uuid.clone()).collect();
    let carried = topic::carry_outside_window(&row_maps(prev(TAB_ZOOM)), today, &have_uuid, r_ref);
    let mut zoom_rows: Vec<Vec<(&'static str, String)>> = final_facts
        .iter()
        .map(|f| {
            vec![
                ("deal_id", f.deal_id.clone()),
                ("date", f.date.clone()),
                ("kind", "実施".to_string()),
                ("source", "zoom".to_string()),
                ("certainty", f.certainty.clone()),
                ("zoom_meeting_id", f.zoom_meeting_id.clone()),
                ("start_jst", f.start_jst.clone()),
                ("end_jst", f.end_jst.clone()),
                ("uuid", f.uuid.clone()),
                ("period", f.period.clone()),
            ]
        })
        .collect();
    for c in &carried {
        zoom_rows.push(
            ZOOM_COLS
                .iter()
                .map(|k| (*k, c.get(*k).cloned().unwrap_or_default()))
                .collect(),
        );
    }
    out.stats
        .insert("会議番号".into(), r.mail.len().to_string());
    out.stats
        .insert("共有の部屋の番号".into(), r.shared.len().to_string());
    out.stats
        .insert("共有の部屋の判定".into(), decisions.len().to_string());
    out.stats
        .insert("番号で付いた開催".into(), facts.len().to_string());
    out.stats
        .insert("件名で付いた開催".into(), topic_out.rows.len().to_string());
    out.stats.insert(
        "件名で付け直した開催".into(),
        topic_out.repointed.len().to_string(),
    );
    out.stats
        .insert("前回から残した開催".into(), carried.len().to_string());
    out.stats.insert(
        "HubSpot (差分の読み取りまで)".into(),
        hs_after_delta.to_string(),
    );
    for (n, (m, t, _)) in &rates {
        out.stats.insert(format!("読み方 {n}"), format!("{m}/{t}"));
    }
    out.tables
        .insert(TAB_MAIL_DATES.into(), with_cols(date_rows, &MAIL_DATE_COLS));
    out.tables
        .insert(TAB_HISTORY.into(), with_cols(history, &HISTORY_COLS));
    out.tables
        .insert(TAB_ZOOM.into(), with_cols(zoom_rows, &ZOOM_COLS));
    // 1 通ごとの読みは 3 つの表を作り終えたら要らない (10 万通余りで 0.1GB 近い)
    drop(hits_selected);
    drop(groups);
    drop(by_id);
    drop(mails);
    drop(signals);
    super::mark("c3.links");
    // 案内メールの会議番号で取引が分かる録画 (Python の `history.run` の最後。台帳は C4 が渡す)
    {
        let by_decision: HashMap<&str, &resolver::Decision> =
            decisions.iter().map(|d| (d.uuid.as_str(), d)).collect();
        let mut links: Map<String, Value> = Map::new();
        for (d, start, uuid, topic, mid) in &recordings {
            links.insert(
                uuid.clone(),
                json!({"uuid": uuid, "meeting_id": mid, "start_jst": start, "topic": topic, "deal_id": d}),
            );
        }
        for row in ledger {
            let mid = sv(row, "meeting_id");
            if !r.mail.contains_key(&mid) {
                continue;
            }
            let uuid = sv(row, "uuid");
            let start = sv(row, "start_jst");
            let topic = sv(row, "topic");
            let deal = if r.shared.contains_key(&mid) {
                by_decision
                    .get(uuid.as_str())
                    .filter(|d| d.status == "linked")
                    .and_then(|d| d.deal.as_ref())
                    .map(|p| r.deals[p.deal].id.clone())
            } else {
                r.assign(&mid, &uuid, &start, &topic, false)
                    .map(|p| r.deals[p.deal].id.clone())
            };
            if let Some(did) = deal {
                links.insert(
                    uuid.clone(),
                    json!({"uuid": uuid, "deal_id": did, "start_jst": start, "topic": topic}),
                );
            }
        }
        out.recording_links = links.into_iter().map(|(_, v)| v).collect();
    }
    out.graph = graph
        .iter()
        .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
        .collect();
    {
        let a = &mut out.artifacts;
        a.insert(
            A_EVIDENCE.into(),
            super::state::lines(out.zoom_evidence.iter()),
        );
        a.insert(A_EVIDENCE_VERSION.into(), ZOOM_EVIDENCE_VERSION.to_string());
        a.insert(
            A_GRAPH.into(),
            serde_json::to_string(&out.graph).expect("JSON"),
        );
        if let Some(d) = arts.get(A_ZOOM_CACHE_DATE) {
            a.insert(A_ZOOM_CACHE_DATE.into(), d);
        }
        a.insert(
            A_MAIL_HISTORY.into(),
            super::state::record_lines(&out.tables[TAB_HISTORY]),
        );
        a.insert(
            A_ZOOM_HELD.into(),
            Value::Array(super::state::records(&out.tables[TAB_ZOOM])).to_string(),
        );
        a.insert(
            A_RECORDING_LINKS.into(),
            super::state::lines(out.recording_links.iter()),
        );
        a.insert(
            A_TOPIC_CONFLICTS.into(),
            super::state::lines(r.id_topic_conflicts.borrow().values()),
        );
    }
    // 保存済みの読みが別の原因でまた効かなくなっても書かないように、前の夜と比べる (行の数だけでは種類が消えても通る)
    let (blockers, notes) = kept_reads_check(
        prev_signals.then_some(prev_llm),
        now_llm,
        arts.get(A_MAIL_HISTORY).as_deref(),
        &out.tables[TAB_HISTORY],
    );
    for n in &notes {
        tracing::warn!(note = %n, "consulting sync: メールの表を前の夜と比べていません");
    }
    out.write_blockers.extend(blockers);
    out.compare_notes = notes;
    for n in [TAB_HISTORY, TAB_MAIL_DATES, TAB_ZOOM] {
        if let Err(e) =
            super::write_ready(n, &out.tables[n], previous, super::WriteKind::Rebuilt, true)
        {
            out.write_blockers.push(e);
        }
    }
    out.ready_to_write = out.write_blockers.is_empty();
    out.hubspot_requests = hs.requests.get();
    out.zoom_requests = cache_requests + pmi_requests;
    out.took_secs = started.elapsed().as_secs();
    super::mark("c3.end");
    Ok(out)
}

/// 1 晩で減ってよい割合 (Python の書く直前の下限と同じ 1%)
const KEEP_RATIO: f64 = 0.99;

/// 保存済みの MiniMax の読みと、それで種類の付いたメールの行が、前の夜より 1% を超えて減ったら止める理由と、
/// 前の夜の控えが無くて比べられなかった所 (止める理由, 比べていない所)。
/// - `prev_llm`: 前の夜の 1 通ごとの読み (`mail_history_signals.jsonl`) のうち `_llm` が付いた数。ファイルが無ければ None
/// - `now_llm`: 今夜の同じ数
/// - `prev_history`: 前の夜の `mail_history.jsonl` (`CS_日次状態` の中。毎晩作り直す)。行の数と「種類なし」以外の行の数を比べる
///
/// 読めない行が 1 行でもあれば止める (黙って比べずに通さない)。ファイルが無い・空 (初めての回、Python が書いた次の夜など)
/// ときは比べず、比べていないことを返す。ここではシートの行数とは比べない (AI を使わない夜はメールの 2 表を書かず、
/// シートには前の夜の行数が残るため)。AI の夜にシートの表と比べるのは `nightly.rs` の `ai_table_blockers`。
fn kept_reads_check(
    prev_llm: Option<usize>,
    now_llm: usize,
    prev_history: Option<&str>,
    history: &Table,
) -> (Vec<String>, Vec<String>) {
    let dropped =
        |before: usize, now: usize| before > 0 && (now as f64) < before as f64 * KEEP_RATIO;
    let kinded = |k: &str| !k.is_empty() && k != NO_KIND;
    let (mut stop, mut notes) = (Vec::new(), Vec::new());
    match prev_llm {
        None => notes.push(format!(
            "前の夜の {A_SIGNALS} が無いので、保存済みの MiniMax の読みの数を前の夜と比べていません"
        )),
        Some(0) => notes.push(
            "前の夜の保存済みの MiniMax の読みが 0 通なので、読みの数を前の夜と比べていません".into(),
        ),
        Some(before) if dropped(before, now_llm) => stop.push(format!(
            "保存済みの MiniMax のメールの読みが前の夜より 1% を超えて減りました ({before} → {now_llm} 通)"
        )),
        Some(_) => {}
    }
    let lines: Vec<&str> = prev_history
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() {
        notes.push(format!(
            "前の夜の {A_MAIL_HISTORY} が{}ので、{TAB_HISTORY} を前の夜と比べていません",
            if prev_history.is_none() {
                "無い"
            } else {
                "空な"
            }
        ));
        return (stop, notes);
    }
    let (mut with_kind, mut broken) = (0usize, 0usize);
    for l in &lines {
        match serde_json::from_str::<Value>(l) {
            Ok(v) => with_kind += usize::from(kinded(&sv(&v, "種類"))),
            Err(_) => broken += 1,
        }
    }
    if broken > 0 {
        stop.push(format!(
            "前の夜の {A_MAIL_HISTORY} に読めない行が {broken} 行あり、{TAB_HISTORY} を前の夜と比べられません"
        ));
        return (stop, notes);
    }
    let rows = lines.len();
    let ki = history.cols.iter().position(|c| c == "種類");
    let now_kind = ki.map_or(0, |i| {
        history
            .rows
            .iter()
            .filter(|r| r.get(i).is_some_and(|k| kinded(k)))
            .count()
    });
    if dropped(rows, history.rows.len()) {
        stop.push(format!(
            "{TAB_HISTORY} の行が前の夜より 1% を超えて減りました ({rows} → {} 行)",
            history.rows.len()
        ));
    }
    if dropped(with_kind, now_kind) {
        stop.push(format!(
            "{TAB_HISTORY} の種類の付いた行が前の夜より 1% を超えて減りました ({with_kind} → {now_kind} 行)"
        ));
    }
    (stop, notes)
}

fn with_cols(rows: Vec<Vec<(&'static str, String)>>, cols: &[&str]) -> Table {
    // Python は TSV に書くときに、値のタブと改行を空白にしていた (`build_sheets.write_tsv`)。件名にタブがあるメールがある
    let rows = rows
        .into_iter()
        .map(|r| {
            r.into_iter()
                .map(|(k, v)| (k, super::pyfmt::cell(v)))
                .collect()
        })
        .collect();
    let mut t = Table::from_rows(rows);
    if t.cols.is_empty() {
        t.cols = cols.iter().map(|c| c.to_string()).collect();
    }
    t
}

/// 担当者 (退職者も。チーム付き)
async fn collect_owners(hs: &Hs<'_>) -> Result<Vec<Owner>, C3Error> {
    let mut owners = Vec::new();
    let mut seen = HashSet::new();
    for archived in [false, true] {
        let mut after: Option<String> = None;
        loop {
            let c = hs.client;
            let a = after.clone();
            let j = hs.retry(|| c.owners_page(archived, a.as_deref())).await?;
            for o in j
                .get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let id = sv(o, "id");
                if !seen.insert(id.clone()) {
                    continue;
                }
                owners.push(Owner {
                    id,
                    email: sv(o, "email"),
                    first: sv(o, "firstName"),
                    last: sv(o, "lastName"),
                    teams: o
                        .get("teams")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|t| sv(t, "name"))
                        .filter(|n| !n.is_empty())
                        .collect(),
                });
            }
            match j.pointer("/paging/next/after").map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }) {
                Some(a) if !a.is_empty() => after = Some(a),
                _ => break,
            }
        }
    }
    Ok(owners)
}

/// 取引の担当者 (コンタクト) の名前・メール・会社
async fn collect_contacts(
    hs: &Hs<'_>,
    deal_ids: &[String],
) -> Result<HashMap<String, Vec<Contact>>, C3Error> {
    let assoc = hs.assoc("deals", "contacts", deal_ids).await?;
    let ids: Vec<String> = assoc
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut props: HashMap<String, Contact> = HashMap::new();
    for chunk in ids.chunks(100) {
        let c = hs.client;
        let got = hs
            .retry(|| {
                c.batch_read(
                    "contacts",
                    chunk,
                    &["firstname", "lastname", "email", "company"],
                )
            })
            .await?;
        for r in got {
            let g = |k: &str| r.properties.get(k).cloned().flatten().unwrap_or_default();
            props.insert(
                r.id.clone(),
                Contact {
                    first: g("firstname"),
                    last: g("lastname"),
                    email: g("email"),
                    company: g("company"),
                },
            );
        }
    }
    Ok(assoc
        .into_iter()
        .map(|(did, cs)| {
            (
                did,
                cs.iter().filter_map(|c| props.get(c).cloned()).collect(),
            )
        })
        .collect())
}

/// Zoom の利用者の個人の部屋の番号 → メール (読み取り)。呼び出し回数も返す
async fn collect_pmis(zoom: &ZoomClient) -> Result<(HashMap<String, String>, u32), String> {
    let mut out = HashMap::new();
    let mut n = 0;
    for status in ["active", "inactive", "pending"] {
        let mut token = String::new();
        loop {
            let mut path = format!("/users?page_size=300&status={status}");
            if !token.is_empty() {
                path.push_str(&format!("&next_page_token={token}"));
            }
            let mut tries = 0;
            let (code, body) = loop {
                n += 1;
                match zoom.get_v2(&path).await {
                    Ok(x) => break x,
                    Err(ZoomError::Transient(_)) if tries < 4 => {
                        tries += 1;
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    Err(_) => return Err("Zoom の利用者の一覧を読めません".into()),
                }
            };
            if code != 200 {
                break;
            }
            for u in body
                .get("users")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let pmi = sv(u, "pmi");
                if !pmi.is_empty() && pmi != "0" {
                    out.insert(pmi, sv(u, "email"));
                }
            }
            token = sv(&body, "next_page_token");
            if token.is_empty() {
                break;
            }
        }
    }
    Ok((out, n))
}

/// 過去分の読み取りの設定
#[derive(Clone, Copy, Debug)]
pub struct BackfillConfig {
    pub stops: llm::Stops,
    pub workers: usize,
    /// 1 週間の枠の残りがこの % を切ったら、過去分は新しいメールを投げない (毎晩の分の下限より高くし、
    /// 過去分が枠を使い切って次の夜からの毎晩の分を止めないようにする。60 は Claude の案。非公開リポジトリの今の main は 40)
    pub min_weekly_pct: f64,
}

/// 過去分のメールの、1 週間の枠の残りの下限の既定 (%)
pub const BACKFILL_MIN_WEEKLY_PCT: f64 = 60.0;

/// 過去分の読み取りの結果
#[derive(Debug, Default)]
pub struct BackfillOut {
    /// `_llm` を足した 1 通ごとの読み (1 通も読めなければ None = 前のまま)
    pub signals: Option<String>,
    /// まだ今の版の `_llm` が無かったメール (読む前)
    pub todo: usize,
    pub read: usize,
    pub failed: usize,
    /// 途中で新しいメールを投げるのをやめた理由
    pub stopped: Option<String>,
}

/// 過去分の読み取りで本文を読む項目 (印は件名と本文だけで作るので HTML は読まない)
const BACKFILL_PROPS: [&str; 4] = [
    "hs_email_subject",
    "hs_email_text",
    "hs_timestamp",
    "hs_email_direction",
];

/// 1 通ごとの読みのうち、今の版の `_llm` が無いメールを新しい順に読み、`_llm` を足す
/// (Python の `fill_from_sheet.mail_kind_backfill` → `llm_kind.backfill`)。
/// 毎晩の新しい分を読み終えたあとに、夜の更新の残りの時間と枠だけで読む。読めなかったメールは次の夜に続きから読む。
/// 本文は HubSpot から 100 通ずつ読み、残さない
pub async fn backfill(
    client: &HubSpotClient,
    mm: &crate::consulting_sync::ai::MiniMax,
    signals: &str,
    cfg: BackfillConfig,
) -> BackfillOut {
    use futures::stream::FuturesUnordered;
    let mut out = BackfillOut::default();
    let mut todo: Vec<(String, String)> = Vec::new();
    for line in signals.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.pointer("/_llm/v").and_then(Value::as_i64) == Some(llm::VERSION) {
            continue;
        }
        let id = sv(&v, "id");
        if !id.is_empty() {
            todo.push((sv(&v, "ts"), id));
        }
    }
    // 新しいメールから読む (画面で見る直近の分を先に埋める)
    todo.sort_by(|a, b| b.0.cmp(&a.0));
    out.todo = todo.len();
    let hs = Hs {
        client,
        requests: std::cell::Cell::new(0),
    };
    let stop_reason = |stopped: &mut Option<String>, w: String| {
        stopped.get_or_insert(w);
    };
    let mut fresh: HashMap<String, Value> = HashMap::new();
    let mut queue: std::collections::VecDeque<(String, MailObj)> = Default::default();
    let mut pos = 0usize;
    let mut running = FuturesUnordered::new();
    let workers = cfg.workers.max(1);
    // MiniMax 側の都合 (HTTP の失敗・通信の失敗など) で続けて読めなかった数。10 通続けば、その夜の過去分は止める。
    // 答えは返ったのに使えなかったメールは MiniMax が動いているので 0 に戻す (前の夜に読めなかったメールが
    // 先頭に並んでも止まらないように)
    let mut in_a_row = 0usize;
    loop {
        if out.stopped.is_none() {
            let why = if in_a_row >= llm::STOP_AFTER_FAILURES {
                tracing::warn!(
                    "consulting sync: 過去分のメールを MiniMax 側の都合で {} 通続けて読めなかったので、この夜の過去分は止めます",
                    llm::STOP_AFTER_FAILURES
                );
                Some(format!(
                    "MiniMax 側の都合で {} 通続けて読めなかった",
                    llm::STOP_AFTER_FAILURES
                ))
            } else if cfg.stops.passed_new() {
                Some("夜の更新の残り時間".to_string())
            } else if mm.exhausted() {
                Some("呼び出しの回数の上限".to_string())
            } else if let Some(w) = mm.stop_reason().await {
                Some(w)
            } else {
                match mm.weekly_left().await {
                    Some(w) if w >= cfg.min_weekly_pct => None,
                    Some(w) => Some(format!(
                        "MiniMax の 1 週間の枠の残りが {}% で、過去分の下限 {}% を切った",
                        w, cfg.min_weekly_pct
                    )),
                    None => Some("MiniMax の枠の残りを読めない".to_string()),
                }
            };
            if let Some(w) = why {
                stop_reason(&mut out.stopped, w);
            }
        }
        // 本文を先に読み、終わった順に次を投げる
        while out.stopped.is_none() && queue.len() < workers * 2 && pos < todo.len() {
            let ids: Vec<String> = todo[pos..(pos + 100).min(todo.len())]
                .iter()
                .map(|t| t.1.clone())
                .collect();
            pos += ids.len();
            match hs.read_mails(&ids, &BACKFILL_PROPS).await {
                Ok(got) => {
                    for id in ids {
                        if let Some(p) = got.get(&id) {
                            let g = |k: &str| p.get(k).cloned().unwrap_or_default();
                            queue.push_back((
                                id,
                                MailObj {
                                    subject: g("hs_email_subject"),
                                    text: g("hs_email_text"),
                                    ts: g("hs_timestamp"),
                                    direction: g("hs_email_direction"),
                                    ..Default::default()
                                },
                            ));
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "consulting sync: 過去分のメールの本文を読めないので、残りは次の夜に読みます");
                    stop_reason(&mut out.stopped, "HubSpot から本文を読めない".into());
                }
            }
        }
        while out.stopped.is_none() && running.len() < workers {
            let Some((id, o)) = queue.pop_front() else {
                break;
            };
            running.push(async move {
                let m = llm::Mail {
                    id: &id,
                    subject: &o.subject,
                    text: &o.text,
                    ts: &o.ts,
                    direction: &o.direction,
                };
                let got = llm::read_mail_why(mm, &m).await.map(|mut g| {
                    g.insert("hash".into(), json!(llm::body_hash(&o.subject, &o.text)));
                    Value::Object(g)
                });
                (id, got)
            });
        }
        if running.is_empty() {
            break;
        }
        let next = match cfg.stops.hard_stop {
            Some(t) => tokio::select! {
                r = running.next() => r,
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(t)) => {
                    stop_reason(&mut out.stopped, "夜の更新の残り時間 (読んでいる途中のメールは次の夜に読む)".into());
                    break;
                }
            },
            None => running.next().await,
        };
        match next {
            Some((id, Ok(v))) => {
                out.read += 1;
                in_a_row = 0;
                fresh.insert(id, v);
            }
            Some((_, Err(side))) => {
                out.failed += 1;
                if side {
                    in_a_row += 1;
                } else {
                    in_a_row = 0;
                }
            }
            None => break,
        }
    }
    drop(running);
    if fresh.is_empty() {
        return out;
    }
    let mut text = String::with_capacity(signals.len() + fresh.len() * 120);
    for line in signals.lines() {
        let id = serde_json::from_str::<Value>(line)
            .ok()
            .map(|v| (sv(&v, "id"), v));
        match id {
            Some((id, mut v)) if fresh.contains_key(&id) => {
                if let Some(m) = v.as_object_mut() {
                    m.insert("_llm".into(), fresh.remove(&id).unwrap_or(Value::Null));
                }
                text.push_str(&v.to_string());
            }
            _ => text.push_str(line),
        }
        text.push('\n');
    }
    out.signals = Some(text);
    out
}

#[cfg(test)]
mod assoc_tests {
    use std::collections::{BTreeSet, HashMap, HashSet};

    use serde_json::json;

    use crate::consulting_sync::fake_hubspot::{start, FakeHubSpot};

    #[test]
    fn 外した結び付けのメールは取引の結び付けから外れる() {
        use super::{drop_excluded, Previous, Table};
        let mut graph: std::collections::BTreeMap<String, BTreeSet<String>> = [
            (
                "d1".to_string(),
                ["m1", "m2"].iter().map(|s| s.to_string()).collect(),
            ),
            (
                "d2".to_string(),
                ["m2"].iter().map(|s| s.to_string()).collect(),
            ),
        ]
        .into();
        let mut previous = Previous::default();
        // 無ければ何もしない
        drop_excluded(&previous, &mut graph).unwrap();
        assert_eq!(graph["d1"].len(), 2);
        previous.tables.insert(
            crate::consulting_sync::extras::TAB_EXCLUDED.into(),
            Table {
                cols: vec!["種類".into(), "番号".into(), "deal_id".into()],
                rows: vec![vec!["メール".into(), "m2".into(), "d1".into()]],
            },
        );
        drop_excluded(&previous, &mut graph).unwrap();
        // (m2, d1) だけ外れ、同じメールのほかの取引 (d2) は残る
        assert_eq!(graph["d1"], BTreeSet::from(["m1".to_string()]));
        assert_eq!(graph["d2"], BTreeSet::from(["m2".to_string()]));
        // 読めない一覧なら止める
        previous
            .tables
            .get_mut(crate::consulting_sync::extras::TAB_EXCLUDED)
            .unwrap()
            .rows = vec![vec!["通話".into(), "1".into(), "2".into()]];
        assert!(drop_excluded(&previous, &mut graph).is_err());
    }

    /// 取引 d1 (会社 example.co.jp・担当者 1 人は別のアドレス) と d2 に、同じ他社あてのメールが付いている
    async fn 他社あてを外す(
        deals: &str,
        known: bool,
    ) -> (
        std::collections::BTreeMap<String, BTreeSet<String>>,
        (usize, usize),
        Vec<String>,
    ) {
        let mut fake = FakeHubSpot::default();
        fake.link("deals", "contacts", "1", &["11"]);
        fake.link("deals", "companies", "1", &["21"]);
        if known {
            fake.object(
                "contacts",
                "11",
                json!({"email": "Hito@Other-Mail.example", "hs_additional_emails": null}),
            );
            fake.object("companies", "21", json!({"domain": "example.co.jp"}));
        }
        let mail = |f: &str, t: &str, c: &str| json!({"hs_email_from_email": f, "hs_email_to_email": t, "hs_email_cc_email": c});
        for (id, m) in [
            (
                "101", // 会社のドメイン
                mail("a@example.co.jp", "me@uchi.example", ""),
            ),
            (
                "102", // 下のドメイン
                mail("me@uchi.example", "a@mail.example.co.jp", ""),
            ),
            (
                "103", // 担当者のアドレス
                mail("me@uchi.example", "hito@other-mail.example", ""),
            ),
            (
                "104", // 他社とCCに会社の人
                mail("x@tasha.example", "me@uchi.example", "a@example.co.jp"),
            ),
            (
                "105", // 他社だけ
                mail("x@tasha.example", "me@uchi.example;y@betsu.example", ""),
            ),
            (
                "106", // 似た名前の他社
                mail("x@notexample.co.jp", "me@uchi.example", ""),
            ),
            ("107", mail("me@uchi.example", "you@uchi.example", "")),
            (
                "108", // 会議の知らせ
                mail("no-reply@zoom.us", "me@uchi.example", ""),
            ),
            ("109", mail("", "", "")),
            (
                "111", // 担当者と同じ別ドメインの同僚
                mail("doryo@other-mail.example", "me@uchi.example", ""),
            ),
        ] {
            fake.object("emails", id, m);
        }
        let ids = [
            "101", // 会社のドメイン
            "102", // 下のドメイン
            "103", // 担当者のアドレス
            "104", // 他社とCCに会社の人
            "105", // 他社だけ
            "106", // 似た名前の他社
            "107", // 社内だけ
            "108", // 会議の知らせ
            "109", // 相手が空
            "110", // 読めない
            "111", // 担当者と同じ別ドメインの同僚
        ];
        let all: BTreeSet<String> = ids.iter().map(|s| s.to_string()).collect();
        let mut graph = [("1".to_string(), all.clone()), ("2".to_string(), all)].into();
        let (fake, client) = start(fake).await;
        let hs = super::Hs {
            client: &client,
            requests: std::cell::Cell::new(0),
        };
        let deals = super::own_mail_deals(deals).unwrap();
        let got =
            super::drop_other_companies(&hs, &deals, &["uchi.example".to_string()], &mut graph)
                .await
                .unwrap();
        (graph, got, fake.paths())
    }

    #[tokio::test]
    async fn 設定した取引だけ他社あてのメールが外れる() {
        let (g, got, _) = 他社あてを外す(" 1 , ", true).await;
        assert_eq!(got, (2, 0));
        assert_eq!(g["2"].len(), 11);
        let gone: Vec<&str> = g["2"].difference(&g["1"]).map(String::as_str).collect();
        assert_eq!(gone, ["105", "106"]);
    }

    #[tokio::test]
    async fn 設定が空なら何も読まず何も外さない() {
        for deals in ["", "999"] {
            let (g, got, paths) = 他社あてを外す(deals, true).await;
            assert_eq!((g["1"].len(), got), (11, (0, 0)));
            assert!(paths.is_empty());
        }
    }

    #[tokio::test]
    async fn 会社の人が分からない取引は外さずに数で知らせる() {
        let (g, got, _) = 他社あてを外す("1", false).await;
        assert_eq!((g["1"].len(), got), (11, (0, 1)));
    }

    #[test]
    fn 個人用と社内と会議のドメインは会社のドメインにしない() {
        let own = super::addresses([
            "a@kaisha.example;b@gmail.com",
            "c@abc.ocn.ne.jp",
            "d@uchi.example",
            "e@zoom.us",
        ]);
        let firms = [" Honsha.example ".to_string(), "yahoo.co.jp".to_string()];
        let got = super::company_domains(&own, firms, &["uchi.example".to_string()]);
        let got: Vec<&str> = got.iter().map(String::as_str).collect();
        assert_eq!(got, ["honsha.example", "kaisha.example"]);
    }

    #[test]
    fn 取引の番号でない設定なら止める() {
        assert!(super::own_mail_deals("1,x2").is_err());
        assert!(super::own_mail_deals("").unwrap().is_empty());
    }

    #[test]
    fn 保存済みのminimaxの読みで種類と日付を置き換える() {
        use super::{apply_llm, body_hash, kept_llm, Sig};
        let sig = |kind: &str, extra: serde_json::Value| {
            let mut v = json!({
                "id": "m1", "subject": "s", "direction": "EMAIL", "ts": "2026-11-02T01:00:00Z",
                "_base": {"kind": "candidates", "date": null, "scheduling": true, "zoom": true},
                "_reply": null, "_application": false, "_previous": {"kind": "held"},
                "_resched": false, "_scheduling": true,
                "_llm": {"kind": kind, "mtg_date": "2026-11-05", "next_planned": "", "v": 1, "hash": "h"},
            });
            for (k, x) in extra.as_object().unwrap() {
                v["_llm"][k] = x.clone();
            }
            v
        };
        // MTG予定: 決まりの読みの印 (scheduling・zoom) は残し、日付と出どころを読みにする
        let a = apply_llm(&sig("MTG予定", json!({}))).unwrap();
        assert_eq!(a["_base"]["kind"], "planned");
        assert_eq!(a["_base"]["date"], "2026-11-05");
        assert_eq!(a["_base"]["basis"], "MiniMax");
        assert_eq!(a["_base"]["sent"], "2026-11-02T10:00:00+09:00");
        assert_eq!(a["_base"]["zoom"], true);
        assert_eq!(a["_base"]["is_reply"], false);
        assert_eq!(a["_reply"], a["_base"]);
        assert_eq!(a["_previous"], serde_json::Value::Null);
        assert_eq!(a["_scheduling"], false);
        // 応募の報告: 日付の読みは無く、応募の報告の印だけ
        let b = apply_llm(&sig("応募の報告", json!({}))).unwrap();
        assert_eq!(b["_base"], serde_json::Value::Null);
        assert_eq!(b["_application"], true);
        // 取り下げ: 新しい日が無ければ読みは無く、日時の変更の印だけ。あればその日を予定にする
        let c = apply_llm(&sig("MTG取り下げ", json!({}))).unwrap();
        assert_eq!(
            (c["_base"].clone(), c["_resched"].clone()),
            (serde_json::Value::Null, json!(true))
        );
        let c2 = apply_llm(&sig("MTG取り下げ", json!({"next_planned": "2026-11-09"}))).unwrap();
        assert_eq!(c2["_base"]["date"], "2026-11-09");
        // 候補: 決まりの読みが候補ならそれを使う
        let d = apply_llm(&sig("MTG候補", json!({}))).unwrap();
        assert_eq!(d["_base"]["basis"], serde_json::Value::Null);
        assert_eq!(d["_scheduling"], true);
        // 選択肢に無い種類・送信時刻が無い・読みが無いときは当てない
        assert!(apply_llm(&sig("その他", json!({}))).is_none());
        let mut no_ts = sig("MTG予定", json!({}));
        no_ts["ts"] = json!("");
        assert!(apply_llm(&no_ts).is_none());
        // Sig は当てた値で組み立て、保存する行は元のまま
        let raw = sig("応募の報告", json!({}));
        let s = Sig::new(&raw, true);
        assert!(s.application && s.base.is_none());
        assert_eq!(&*s.line, raw.to_string().as_str());
        assert!(
            !Sig::new(&raw, false).application,
            "使わない設定では元の読みのまま"
        );
        // 読み直したメールは、件名と本文が同じなら前の読みを引き継ぐ
        let h = body_hash("件名", "本文");
        assert_eq!(h, "7960c6f7de72b62f", "Python の body_hash と同じ");
        let line = json!({"id": "m1", "_llm": {"kind": "MTG予定", "v": 1, "hash": h}}).to_string();
        assert!(kept_llm(&line, "件名", "本文").is_some());
        assert!(kept_llm(&line, "件名", "変わった本文").is_none());
    }

    #[test]
    fn 保存済みの読みが効かなくなった夜は書かない() {
        use super::{kept_reads_check, Table, NO_KIND};
        // 前の夜: 100 行 (種類の付いた行 90、種類なし 10)、読みの付いたメール 50 通
        let row = |kind: &str| vec!["d1".to_string(), kind.to_string()];
        let table = |kinded: usize, none: usize| Table {
            cols: vec!["deal_id".into(), "種類".into()],
            rows: (0..kinded)
                .map(|_| row("MTG実施"))
                .chain((0..none).map(|_| row(NO_KIND)))
                .collect(),
        };
        let prev = (0..100)
            .map(|i| {
                let k = if i < 90 { "MTG実施" } else { NO_KIND };
                format!("{}\n", json!({"deal_id": "d1", "種類": k}))
            })
            .collect::<String>();
        let stop = |llm: usize, t: &Table| {
            let (e, notes) = kept_reads_check(Some(50), llm, Some(&prev), t);
            assert!(notes.is_empty(), "前の夜の控えがあれば比べる: {notes:?}");
            e
        };
        // 1. 行が 2% 減る (1% の下限は書く表だけを見ていたので止まらなかった)
        assert!(stop(50, &table(88, 10))
            .iter()
            .any(|e| e.contains("行が前の夜より")));
        // 2. 行が約 2 割減る
        assert!(!stop(50, &table(72, 8)).is_empty());
        // 3. 行は減らず、種類の付いた行が「種類なし」になる
        let e = stop(50, &table(80, 20));
        assert!(e.iter().any(|e| e.contains("種類の付いた行")), "{e:?}");
        assert_eq!(e.len(), 1, "行の数では止めない: {e:?}");
        // 4. 保存済みの読みの一部が欠ける (表はまだ変わらない)
        let e = stop(45, &table(90, 10));
        assert!(e.iter().any(|e| e.contains("読みが前の夜より")), "{e:?}");
        // 通る: 変わらない・1% 以内・増える
        assert!(stop(50, &table(90, 10)).is_empty());
        assert!(
            kept_reads_check(Some(1000), 991, Some(&prev), &table(90, 10))
                .0
                .is_empty()
        );
        assert!(stop(60, &table(95, 20)).is_empty());
    }

    #[test]
    fn 前の夜のメールの控えが無い夜は比べていないと出し_読めない夜は書かない() {
        use super::{kept_reads_check, Table};
        let now = Table {
            cols: vec!["deal_id".into(), "種類".into()],
            rows: vec![vec!["d1".into(), "MTG実施".into()]],
        };
        // 初めての回・Python が書いた次の夜: 両方とも無い。止めずに、比べていないことを 2 つ返す
        let (e, notes) = kept_reads_check(None, 10, None, &now);
        assert!(e.is_empty(), "{e:?}");
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes
            .iter()
            .any(|n| n.contains("mail_history.jsonl が無い")));
        assert!(notes
            .iter()
            .any(|n| n.contains("mail_history_signals.jsonl が無い")));
        // 空のファイル・読みが 0 通も、比べていないと出す
        let (e, notes) = kept_reads_check(Some(0), 10, Some("\n"), &now);
        assert!(e.is_empty());
        assert!(notes.iter().any(|n| n.contains("が空な")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("0 通")), "{notes:?}");
        // 読めない行が 1 行でもあれば止める (行の数・種類の数は比べられない)
        let prev = format!(
            "{}\n{{壊れた行\n",
            serde_json::json!({"deal_id": "d1", "種類": "MTG実施"})
        );
        let (e, notes) = kept_reads_check(Some(10), 10, Some(&prev), &now);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].contains("読めない行が 1 行"), "{e:?}");
        assert!(notes.is_empty());
    }

    #[test]
    fn 種類の決まらないメールは決めた日以降だけ種類なしで出す() {
        use super::{kind_or_none, NO_KIND};
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap();
        let since = "2026-10-01";
        assert_eq!(
            kind_or_none(
                "受けた".into(),
                Some(&at("2026-09-01T10:00:00+09:00")),
                since
            ),
            "受けた"
        );
        assert_eq!(
            kind_or_none(String::new(), Some(&at("2026-10-01T00:00:00+09:00")), since),
            NO_KIND
        );
        assert_eq!(
            kind_or_none(String::new(), Some(&at("2026-09-30T23:59:00+09:00")), since),
            ""
        );
        assert_eq!(kind_or_none(String::new(), None, since), "");
        // 日を空にすると出さない
        assert_eq!(
            kind_or_none(String::new(), Some(&at("2026-12-01T10:00:00+09:00")), ""),
            ""
        );
    }

    #[tokio::test]
    async fn 会社にだけ付いたメールは前の夜にシートに出ていた組だけ残す() {
        let mut f = FakeHubSpot::default();
        // 取引 11: 直接 201、担当者 21 の 202、会社 31 の 203 (前の夜に出ていた) と 204 (出ていない)
        f.link("deals", "emails", "11", &["201"]);
        f.link("deals", "contacts", "11", &["21"]);
        f.link("contacts", "emails", "21", &["202"]);
        f.link("deals", "companies", "11", &["31"]);
        f.link("companies", "emails", "31", &["203", "204"]);
        // 取引 12: 前の夜に何も出ていない。会社のメールは付けない
        f.link("deals", "companies", "12", &["31"]);
        for id in ["203", "204"] {
            f.object(
                "emails",
                id,
                json!({"hs_timestamp": "2026-12-01T00:00:00Z"}),
            );
        }
        let (fake, client) = start(f).await;
        let hs = super::Hs {
            client: &client,
            requests: std::cell::Cell::new(0),
        };
        let starts: HashMap<String, String> = [("11", "2026-11-01"), ("12", "2026-11-01")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let shown: HashMap<String, HashSet<String>> =
            [("11".to_string(), HashSet::from(["203".to_string()]))].into();
        let got = super::fetch_assoc(
            &hs,
            &["11".into(), "12".into()],
            &starts,
            "2026-12-24",
            &shown,
        )
        .await
        .unwrap();
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        assert_eq!(got.get("11"), Some(&ids(&["201", "202", "203"])));
        assert!(got.get("12").is_none_or(BTreeSet::is_empty), "{got:?}");
        // 会社の関連は、前の夜に出ていた取引の分だけ読む
        let company_reads = fake
            .paths()
            .iter()
            .filter(|p| p.contains("/deals/companies/"))
            .count();
        assert_eq!(company_reads, 1);
    }

    #[tokio::test]
    async fn 過去分は新しい順に残りの時間だけ読み_読めなかった分は次の夜に読む() {
        use super::{backfill, llm, BackfillConfig};
        use crate::consulting_sync::ai::{fake, MiniMax};
        use crate::consulting_sync::fake_hubspot::{start, FakeHubSpot};
        use serde_json::Value;
        use std::time::{Duration, Instant};
        let mut h = FakeHubSpot::default();
        for (id, subject) in [
            ("102", "遅い"),
            ("103", "遅い"),
            ("104", "遅い"),
            ("105", "早い"),
        ] {
            h.object(
                "emails",
                id,
                json!({"hs_email_subject": subject, "hs_email_text": "本文",
                       "hs_timestamp": "2026-12-20T01:00:00Z", "hs_email_direction": "EMAIL"}),
            );
        }
        let (_h, client) = start(h).await;
        let signals: String = [
            json!({"id": "101", "ts": "2026-12-24T00:00:00Z",
                   "_llm": {"kind": "出さない", "mtg_date": "", "next_planned": "", "v": llm::VERSION, "hash": "x"}}),
            json!({"id": "102", "ts": "2026-12-01T00:00:00Z"}),
            json!({"id": "103", "ts": "2026-12-02T00:00:00Z"}),
            json!({"id": "104", "ts": "2026-12-03T00:00:00Z"}),
            json!({"id": "105", "ts": "2026-12-04T00:00:00Z"}),
        ]
        .iter()
        .map(|v| format!("{v}\n"))
        .collect();
        let answer = "{\"kind\": \"出さない\", \"mtg_date\": \"\", \"next_planned\": \"\"}";
        // 遅い夜: 件名「早い」だけすぐ返り、ほかは 30 秒かかる
        let (_slow, url) = fake::start(Box::new(move |b: &Value| {
            let t = b
                .pointer("/messages/0/content")
                .and_then(Value::as_str)
                .unwrap_or("");
            let wait = if t.contains("件名: 早い") { 0 } else { 30 };
            (Duration::from_secs(wait), answer.into(), "stop")
        }))
        .await;
        let mm = MiniMax::for_test(&url);
        let started = Instant::now();
        let cfg = BackfillConfig {
            stops: llm::Stops {
                stop_new: Some(started + Duration::from_millis(300)),
                hard_stop: Some(started + Duration::from_millis(1500)),
            },
            workers: 2,
            min_weekly_pct: super::BACKFILL_MIN_WEEKLY_PCT,
        };
        let night1 = backfill(&client, &mm, &signals, cfg).await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert_eq!((night1.todo, night1.read), (4, 1));
        assert!(night1.stopped.as_deref().unwrap_or("").contains("残り時間"));
        let text1 = night1.signals.unwrap();
        let has = |t: &str, id: &str| {
            t.lines().any(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["id"] == id && v.pointer("/_llm/v").and_then(Value::as_i64) == Some(llm::VERSION)
            })
        };
        // 一番新しい m5 を読み、ほかの行は前のまま
        assert!(has(&text1, "105") && has(&text1, "101"));
        assert!(!has(&text1, "102") && !has(&text1, "103") && !has(&text1, "104"));
        assert_eq!(text1.lines().count(), 5);
        assert!(text1.lines().next().unwrap().contains("\"hash\":\"x\""));
        // 次の夜: 残りの 3 通を読む
        let (_fast, url2) = fake::start(Box::new(move |_: &Value| {
            (Duration::ZERO, answer.into(), "stop")
        }))
        .await;
        let mm2 = MiniMax::for_test(&url2);
        let night2 = backfill(
            &client,
            &mm2,
            &text1,
            BackfillConfig {
                stops: llm::Stops::default(),
                workers: 2,
                min_weekly_pct: super::BACKFILL_MIN_WEEKLY_PCT,
            },
        )
        .await;
        assert_eq!((night2.todo, night2.read, night2.failed), (3, 3, 0));
        let text2 = night2.signals.unwrap();
        assert!(["101", "102", "103", "104", "105"]
            .iter()
            .all(|m| has(&text2, m)));
        // 1 週間の枠の残りが 60% を切った夜は、過去分は 1 通も投げない (毎晩の分の下限 40% より上でも)
        let (low, url3) = fake::start(Box::new(move |_: &Value| {
            (Duration::ZERO, answer.into(), "stop")
        }))
        .await;
        low.weekly.store(55, std::sync::atomic::Ordering::SeqCst);
        let mm3 = MiniMax::for_test(&url3);
        assert!(mm3.ok().await, "毎晩の分は止めない");
        let night3 = backfill(
            &client,
            &mm3,
            &signals,
            BackfillConfig {
                stops: llm::Stops::default(),
                workers: 2,
                min_weekly_pct: super::BACKFILL_MIN_WEEKLY_PCT,
            },
        )
        .await;
        assert_eq!((night3.todo, night3.read), (4, 0));
        assert_eq!(low.chats(), 0);
        assert!(night3.signals.is_none());
        assert!(night3
            .stopped
            .as_deref()
            .unwrap_or("")
            .contains("過去分の下限 60%"));
    }

    /// 毎晩の分と同じく、理由を問わず 10 通続けて読めなければ、その夜の過去分は止める (403 が続く夜など)
    #[tokio::test]
    async fn 過去分は10通続けて読めなければその夜は止める() {
        use super::{backfill, llm, BackfillConfig};
        use crate::consulting_sync::ai::{fake, MiniMax};
        use crate::consulting_sync::fake_hubspot::{start, FakeHubSpot};
        let mut h = FakeHubSpot::default();
        let mut lines = String::new();
        for i in 0..40 {
            let id = format!("{}", 200 + i);
            h.object(
                "emails",
                &id,
                json!({"hs_email_subject": "件名", "hs_email_text": "本文",
                       "hs_timestamp": "2026-12-20T01:00:00Z", "hs_email_direction": "EMAIL"}),
            );
            lines.push_str(&format!(
                "{}\n",
                json!({"id": id, "ts": format!("2026-11-{:02}T00:00:00Z", 1 + i % 28)})
            ));
        }
        let (_h, client) = start(h).await;
        let cfg = BackfillConfig {
            stops: llm::Stops::default(),
            workers: 2,
            min_weekly_pct: super::BACKFILL_MIN_WEEKLY_PCT,
        };
        // 403 (止める理由にならない失敗) が続く
        let (n, url) = fake::scripted(vec![(403, "", "")], 90).await;
        let mm = MiniMax::for_test(&url);
        let night = backfill(&client, &mm, &lines, cfg).await;
        assert_eq!(night.todo, 40);
        assert_eq!(night.read, 0);
        assert!(
            (10..=12).contains(&night.failed),
            "読んでいた途中の分まで: {}",
            night.failed
        );
        assert!(night
            .stopped
            .as_deref()
            .unwrap_or("")
            .contains("10 通続けて読めなかった"));
        assert!(mm.halted().is_none(), "403 ではほかの段は止めない");
        let sent = n.load(std::sync::atomic::Ordering::SeqCst);
        assert!(sent <= 12 * 2, "送った回数: {sent}");
        // 読めた答えが間にあれば、続けての数は戻る (止まらずに最後まで読む)
        let answer = "{\"kind\": \"出さない\", \"mtg_date\": \"\", \"next_planned\": \"\"}";
        let mut steps: Vec<(u16, &'static str, &'static str)> = Vec::new();
        for _ in 0..40 {
            steps.extend([
                (403, "", ""),
                (403, "", ""),
                (403, "", ""),
                (200, answer, "stop"),
            ]);
        }
        let (_, url) = fake::scripted(steps, 90).await;
        let mm = MiniMax::for_test(&url);
        let night = backfill(&client, &mm, &lines, BackfillConfig { workers: 1, ..cfg }).await;
        assert!(night.stopped.is_none(), "{:?}", night.stopped);
        assert_eq!(night.read + night.failed, 40);
    }

    /// 答えは返ったのに使えなかったメールは、続けての数に入れない。前の夜に読めなかったメールが先頭に
    /// 並んでも (2 晩目から)、100 通に 1 通だめなメールがあっても、1 晩に読める数はほとんど落ちない
    #[tokio::test]
    async fn 答えが使えないメールが先頭に並んでも過去分は進む() {
        use super::{backfill, llm, BackfillConfig};
        use crate::consulting_sync::ai::{fake, MiniMax};
        use crate::consulting_sync::fake_hubspot::{start, FakeHubSpot};
        use serde_json::Value;
        use std::time::Duration;
        let mut h = FakeHubSpot::default();
        let mut lines = String::new();
        let mut bad = 0;
        for i in 0..300 {
            let id = format!("{}", 1000 + i);
            // 新しい 15 通 (前の夜に読めずに先頭に残った分) と、残りの 100 通に 1 通は、いつも使えない答えが返る
            let is_bad = i < 15 || i % 100 == 50;
            bad += usize::from(is_bad);
            h.object(
                "emails",
                &id,
                json!({"hs_email_subject": if is_bad { "だめ" } else { "ふつう" }, "hs_email_text": "本文",
                       "hs_timestamp": "2026-12-20T01:00:00Z", "hs_email_direction": "EMAIL"}),
            );
            // i が小さいほど新しい (先に読む)
            lines.push_str(&format!(
                "{}\n",
                json!({"id": id, "ts": format!("2026-12-{:02}T{:02}:{:02}:00Z", 20 - i / 100, 23 - (i % 100) / 5, (i % 5) * 10)})
            ));
        }
        let (_h, client) = start(h).await;
        let answer = "{\"kind\": \"出さない\", \"mtg_date\": \"\", \"next_planned\": \"\"}";
        let (_f, url) = fake::start(Box::new(move |b: &Value| {
            let t = b
                .pointer("/messages/0/content")
                .and_then(Value::as_str)
                .unwrap_or("");
            let a = if t.contains("件名: だめ") {
                "答えです"
            } else {
                answer
            };
            (Duration::ZERO, a.into(), "stop")
        }))
        .await;
        let mm = MiniMax::for_test(&url);
        let night = backfill(
            &client,
            &mm,
            &lines,
            BackfillConfig {
                stops: llm::Stops::default(),
                workers: 2,
                min_weekly_pct: super::BACKFILL_MIN_WEEKLY_PCT,
            },
        )
        .await;
        assert!(night.stopped.is_none(), "止めない: {:?}", night.stopped);
        assert_eq!(night.todo, 300);
        assert_eq!((night.read, night.failed), (300 - bad, bad));
    }
}
