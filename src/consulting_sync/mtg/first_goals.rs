//! C6: 初回MTGで決めた 2 つの目標を読む段 (非公開リポジトリの `first_mtg_goals.py`)。**夜の更新にはつないでいない**。
//!
//! - 対象 (`run`): 直近 7 日 (今日を含む、日本時間) に、設定した部署の人が開いた会議を **録画の有無を問わず** Zoom から読む
//!   (非公開リポジトリの PR #31。録画しない担当者の初回MTGを落とさないため)。
//!   件名に初回の言葉 (初回・キックオフ・顔合わせ。呼び方は問わない) があれば初回。件名から会社が分からない会議
//!   (個人の会議室・既定の名前) は、AI Companion の要約の冒頭 120 文字に初回の言葉があるときだけ初回とみなす。
//!   台帳で社内MTGと分かった回は見ない。同じ取引 (決まらなければ担当者と件名) で 3 日以内に分かれた回は 1 つにまとめる。
//!   `first_meetings` (台帳の録画から件名に「初回MTG」がある回を選ぶ) は、Python との照合用に残してある。
//! - 会話: Zoom の文字起こし → 無ければ Zoom の AI Companion の要約。録画が 1 つも無い回はその旨を注記に書く。
//!   Python と違い、画面共有の動画の資料 (ffmpeg で画面を切り出して読む) と録音の音声認識 (ffmpeg で分ける) は使わない
//!   (2026-12-25 調整役の決定「案 A」)。その旨を結果の注記に書く。
//! - 会話から読めなかった会議も、黙って空にせず「会話からは読めなかった」を結果に残す。
//! - 取引: 件名の会社名で納品管理の取引を探し、会議の日を契約期間に含む取引が 1 件のときだけ。
//!   決まらなければ、担当者 (コンサル担当) の納品管理の取引のうち、契約の始まりの前 60 日〜後 45 日に会議があり、
//!   件名か要約に社名が出るものが 1 件のときだけ。取引が決まらない回は読まずに、理由を `RunOutcome::skipped` に残す。
//!   担当者の取引は続きを最後まで読む。要約の文だけで取引を探してよいのは、初回の言葉・会議の呼び方・日時・記号・
//!   敬称を外して何も残らない件名だけ (`topic_company`。外してよい語の一覧は `NOT_COMPANY` の 1 か所)。1 語でも残れば
//!   会社名があるものとして扱い、取引の社名の鍵が件名に出る取引だけを候補にする。取り出せなければ決めない。
//!   同じ会社の取引が担当者に 2 件以上あれば決めない (2026-12-25 PR #740 のレビュー)。
//! - Zoom を読めなかったところは `RunOutcome::zoom_misses` に残し、次の `run` の `carry` で、その会議・その回だけを
//!   読み直す。期間の始まりは最初のまま、終わりだけ最後に失敗した日まで伸ばす。最初に失敗してから 14 日でやめる。
//!   404 (会議が無い) は読み直さず数だけ残す。1 人の会議の一覧で通信が失敗しても止めずに次の人へ進む。
//!   読もうとした人がいるのに一覧を読めた人が 0 人のとき、開いた回・要約が全部読めなかったとき、HubSpot を全部
//!   読めなかったときは `run` が失敗を返す。
//! - 要約の文だけで取引を探す道への入り口は `link_company` の 1 か所。Zoom の既定の件名 (「○○さんのZoomミーティング」・
//!   個人の会議室) も、その語と担当者の名前を外してからほかの件名と同じ決まりに通す。
//! - 取引に別の会議の案があれば上書きしない (`previous_draft_reason`)。1 回の中で同じ取引に当たった組は古い会議だけを読む。
//! - 保存: HubSpot の取引の 3 項目に「案」として入れる値まで作る。**書く口は止めてある** (`write_gate`)。
//!   設定 `CONSULTING_FIRST_MTG_GOALS_WRITE=1` を入れても、C6 では書く前に止まる。
//!
//! 指示の文 (`first_goals_prompt.txt`) は Python が作った文のまま。

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;
use serde_json::{json, Map, Value};

use super::ledger;
use super::link::{dl_key_of, key_core, s, DL_CORP, DL_NOISE, DL_PREFIX};
use super::minutes::{py_str, truthy};
use crate::consulting_sync::ai::MiniMax;
use crate::consulting_sync::mail::names::company_from_topic;
use crate::consulting_sync::mail::text::nfkc;
use crate::hubspot::HubSpotClient;

const FIRST_MTG: &str = "初回MTG";
const MERGE_DAYS: i64 = 3;
const DEFAULT_BY_WHEN: &str = "契約期間中";
pub const NO_TRANSCRIPT: &str = "文字起こしを取得できませんでした";
/// 会話から目標を読めなかったときに残す注記 (2026-12-25 調整役の指示)
pub const NOT_READ: &str = "会話からは読めなかった";
/// 画面の資料・録音の音声認識を使わないことの注記
pub const NO_SLIDE: &str = "画面共有の資料と録音の音声認識は、このアプリでは読んでいません";
/// 録画が 1 つも無い回の注記 (Python の PR #31)
pub const NO_RECORDING: &str = "録画がありません";
/// 要約のこの文字数までに初回の言葉があれば初回とみなす (要約の後ろには「初回の資料」など別の意味でも出る)
const SUMMARY_HEAD: usize = 120;
/// 会議の一覧・回の一覧を読む上限のページ数
const MEETING_PAGES: usize = 50;
const EXTRACT_PROMPT: &str = include_str!("first_goals_prompt.txt");
const KIND_RETRY_NOTE: &str = "\n\n【やり直し】前回の出力は目標が全部「区分不明」だった。kind は ideal / minimum / unclassified のどれかを英語のままそのまま書く。マインド目標 (目指す難易度が高い目標) は ideal、コミット目標 (絶対に達成する目標) は minimum。どちらか本当に決められないものだけ unclassified。";
const NUMBER_ORDER_NOTE: &str = "数の大小が逆の可能性があります。確かめてください";
const KINDS: [&str; 3] = ["ideal", "minimum", "unclassified"];
const TIMEOUT: Duration = Duration::from_secs(600);
const MAX_TOKENS: u32 = 32000;

pub const PROP_IDEAL: &str = "shokai_mtg_mokuhyou_risou";
pub const PROP_MINIMUM: &str = "shokai_mtg_mokuhyou_zenshin";
pub const PROP_DATA: &str = "shokai_mtg_mokuhyou_data";
const DELIVERY_PIPELINES: [&str; 2] = ["21596025", "743961896"];
const DEAL_PROPS: [&str; 8] = [
    "dealname",
    "pipeline",
    "createdate",
    "contract_start_date",
    "contract_expiration_date",
    PROP_IDEAL,
    PROP_MINIMUM,
    PROP_DATA,
];

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

fn label(kind: &str) -> &'static str {
    match kind {
        "ideal" => "マインド目標",
        "minimum" => "コミット目標",
        _ => "区分不明",
    }
}

/// Python の `str.isspace`
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn strip(t: &str) -> &str {
    t.trim_matches(py_space)
}

static WS: LazyLock<Regex> = LazyLock::new(|| rx(r"\s+"));

/// 件名を比べる形 (Python の `norm_topic`)
pub fn norm_topic(t: &str) -> String {
    WS.replace_all(&nfkc(t), "").into_owned()
}

// ------------------------------------------------------------------ 対象を選ぶ

fn start_of(r: &Value) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(&s(r, "start_jst"), "%Y-%m-%d %H:%M").ok()
}

/// 期間内の初回MTG を、同じ件名の分けた録画をまとめた組で返す (新しい順、組の中は古い順。Python の `first_meetings`)
pub fn first_meetings<'v>(rows: &'v [Value], frm: &str, to: &str) -> Vec<Vec<&'v Value>> {
    let picked: Vec<&Value> = rows
        .iter()
        .filter(|r| {
            let day: String = s(r, "start_jst").chars().take(10).collect();
            truthy(r.get("uuid_key").unwrap_or(&Value::Null))
                && s(r, "topic").contains(FIRST_MTG)
                && s(r, "kind") != "社内MTG"
                && frm <= day.as_str()
                && day.as_str() <= to
        })
        .collect();
    group_meetings(picked, |r| norm_topic(&s(r, "topic")))
}

/// 同じ鍵 (件名か取引) で `MERGE_DAYS` 以内に続く回を 1 組にまとめる (新しい順、組の中は古い順。Python の `group_meetings`)
pub fn group_meetings<K: Fn(&Value) -> String>(mut rows: Vec<&Value>, key: K) -> Vec<Vec<&Value>> {
    rows.sort_by_key(|r| s(r, "start_jst"));
    let mut groups: Vec<Vec<&Value>> = Vec::new();
    for r in rows {
        let start = start_of(r);
        let k = key(r);
        let hit = groups.iter_mut().find(|g| {
            let last = start_of(g[g.len() - 1]);
            matches!((start, last), (Some(a), Some(b)) if key(g[0]) == k
                && a - b <= chrono::Duration::days(MERGE_DAYS))
        });
        match hit {
            Some(g) => g.push(r),
            None => groups.push(vec![r]),
        }
    }
    groups.sort_by(|a, b| s(b[b.len() - 1], "start_jst").cmp(&s(a[a.len() - 1], "start_jst")));
    groups
}

// ------------------------------------------------------------------ 録画の無い回も見つける (Python の PR #31)

static FIRST_WORDS: LazyLock<Regex> = LazyLock::new(|| rx(r"初回|キックオフ|顔合わせ"));
/// Zoom が付ける既定の件名の語 (個人の会議室・「○○さんのZoomミーティング」)
static GENERIC_TOPIC: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"(?i)zoom\s*ミーティング|zoom\s*meeting|(?:パーソナル|個人)\s*ミーティング\s*ルーム|personal\s*meeting\s*room",
    )
});
static FIRST_PHRASE: LazyLock<Regex> =
    LazyLock::new(|| rx(r"初回\s*(MTG|MT|ミーティング|お?打ち?合わ?せ)"));

/// 件名か要約に初回の言葉があるか。呼び方は担当者で違う (【初回MTG】・初回MT・【初回お打ち合わせ】など)
pub fn looks_first(topic: &str, summary: &str) -> bool {
    FIRST_WORDS.is_match(&nfkc(topic)) || FIRST_WORDS.is_match(summary)
}

/// 件名から会社が分からない会議 (個人の会議室・既定の名前)。要約で初回かを確かめる
pub fn company_hidden(topic: &str) -> bool {
    GENERIC_TOPIC.is_match(topic) || company_from_topic(topic).is_empty()
}

/// 件名だけで見た初回かどうか
#[derive(Debug, PartialEq, Eq)]
pub enum FirstCheck {
    /// 件名で初回と分かる
    Topic,
    /// 件名から会社が分からないので要約の冒頭で確かめる
    AskSummary,
    /// 初回ではない (件名に会社名があって初回の言葉が無い・社内MTG)
    No,
}

/// 件名で初回か決める (Python の `first_candidates` の前半)
pub fn first_by_topic(r: &Value) -> FirstCheck {
    let topic = s(r, "topic");
    if s(r, "kind") == "社内MTG" {
        FirstCheck::No
    } else if looks_first(&topic, "") {
        FirstCheck::Topic
    } else if company_hidden(&topic) {
        FirstCheck::AskSummary
    } else {
        FirstCheck::No
    }
}

/// 要約の冒頭 (`SUMMARY_HEAD` 文字) に初回の言葉があるか
pub fn first_by_summary(overview: &str) -> bool {
    let head: String = overview.chars().take(SUMMARY_HEAD).collect();
    looks_first("", &head)
}

/// 会議を見つける段の Zoom の読み取り (`ledger::Z`。試験では作り物に差し替える)
#[allow(async_fn_in_trait)]
pub trait ZoomGet {
    async fn zget(
        &self,
        path: &str,
    ) -> Result<(u16, Value), crate::crm::talk_review::zoom::ZoomError>;
}

impl ZoomGet for ledger::Z<'_> {
    async fn zget(
        &self,
        path: &str,
    ) -> Result<(u16, Value), crate::crm::talk_review::zoom::ZoomError> {
        self.get(path).await
    }
}

/// Zoom を読めなかったところ (2026-12-25 PR #740 のレビュー「読めなかった回が黙って抜ける」)。
/// 名前・件名は持たない。呼ぶ側は `RunOutcome::zoom_misses` を残し、次の `run` に `carry` として渡す。
/// 読み直すのは、その人の会議の一覧 (元の期間の回だけ)・その会議の開いた回・その回の要約だけ。
/// 期間と最初に失敗した日は、読み直しで失敗が続いても最初のものを持ち続ける
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ZoomMiss {
    /// 読めなかったもの: 会議の一覧 (`meeting_list`)・開いた回 (`instances`)・要約 (`summary`)
    pub kind: String,
    /// 会議を開いた人の Zoom の ID
    pub user_id: String,
    /// 会議の番号 (会議の一覧のときは空)
    pub meeting_id: String,
    /// 回の UUID (要約のときだけ)
    pub uuid: String,
    /// 最初に失敗したときに読もうとした期間 (日本時間の日付。両端を含む)
    pub from: String,
    pub to: String,
    /// 最初に失敗した日 (日本時間)
    pub first_failed: String,
    /// 最後に読んだときの HTTP の状態か `error`
    pub status: String,
}

impl ZoomMiss {
    fn key(&self) -> (&str, &str, &str, &str) {
        (&self.kind, &self.user_id, &self.meeting_id, &self.uuid)
    }
}

/// 最初に失敗した日からこの日数たったものは読み直さず、`RunOutcome::zoom_gave_up` に出す
pub const RETRY_DAYS: i64 = 14;

/// 失敗の状態の文字。401 (認証切れ) と 429 (混雑) などを見分けられるよう、HTTP の状態があればその数を返す。
/// 通信の失敗は `network`
pub fn err_status(e: &crate::crm::talk_review::zoom::ZoomError) -> String {
    use crate::crm::talk_review::zoom::ZoomError;
    match e {
        ZoomError::Transient(msg) => {
            let code: String = msg
                .split("http ")
                .nth(1)
                .unwrap_or("")
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if code.is_empty() {
                "network".into()
            } else {
                code
            }
        }
        _ => "error".into(),
    }
}

/// 前の回の読めなかったところを、読み直すものとあきらめるものに分ける
pub fn split_carry(carry: &[ZoomMiss], today: NaiveDate) -> (Vec<ZoomMiss>, Vec<ZoomMiss>) {
    let oldest = (today - chrono::Duration::days(RETRY_DAYS)).to_string();
    carry
        .iter()
        .cloned()
        .partition(|m| m.first_failed.as_str() > oldest.as_str())
}

/// 今回読めなかったところを、次の回に渡す形にする。前の回から続く失敗は、期間の始まりと最初に失敗した日を引き継ぐ。
/// 会議の一覧・開いた回は、期間の終わりだけを最後に失敗した日まで伸ばす (8 晩以上続いても間の日を抜かさない)。
/// やめるのは最初に失敗した日から `RETRY_DAYS` のまま
pub fn carry_forward(kept: &[ZoomMiss], now: Vec<ZoomMiss>) -> Vec<ZoomMiss> {
    let mut out: Vec<ZoomMiss> = Vec::new();
    for mut m in now {
        if let Some(k) = kept.iter().find(|k| k.key() == m.key()) {
            let failed_on = std::mem::replace(&mut m.first_failed, k.first_failed.clone());
            m.from = k.from.clone();
            m.to = if m.kind == "summary" {
                k.to.clone()
            } else {
                [k.to.clone(), m.to.clone(), failed_on]
                    .into_iter()
                    .max()
                    .unwrap_or_default()
            };
        }
        match out.iter_mut().find(|x| x.key() == m.key()) {
            Some(x) => {
                if m.to > x.to {
                    x.to = m.to;
                }
            }
            None => out.push(m),
        }
    }
    out
}

/// Zoom の読み取りの記録。404 (会議が無い) は何度読んでも変わらないので、読み直しに回さず数だけ残す
#[derive(Debug, Default)]
pub struct Reads {
    /// 読めなかったところ (404 を除く)
    pub misses: Vec<ZoomMiss>,
    /// 会議の一覧が 404 だった人の数
    pub list_not_found: usize,
    /// 開いた回・回の詳細が 404 だった会議の数
    pub meeting_not_found: usize,
    /// 件名に手がかりの無い会議で、要約が 404 だった数
    pub summary_not_found_no_hint: usize,
    /// 会議の一覧を読もうとした人の数
    pub users_attempted: usize,
    /// 会議の一覧を (1 ページ目だけでも) 読めた人の数
    pub lists_read: usize,
    /// HubSpot で取引を探そうとした会議の数と、そのうち HubSpot を読めなかった数
    pub hubspot_tried: usize,
    pub hubspot_failed: usize,
    /// 開いた回の一覧を読もうとした数と、そのうち読めなかった数 (404 は読めた側に数える)
    pub instances_attempted: usize,
    pub instances_failed: usize,
    /// 要約を読もうとした数と、そのうち読めなかった数 (404 は読めた側に数える)
    pub summaries_attempted: usize,
    pub summaries_failed: usize,
    today: String,
    failed_meetings: std::collections::HashSet<String>,
}

impl Reads {
    pub fn new(today: NaiveDate) -> Self {
        Reads {
            today: today.to_string(),
            ..Default::default()
        }
    }

    /// 前の回から続く失敗を、今日また失敗したものとして残す (最初の日と期間は `carry_forward` で引き継ぐ)
    fn again(&mut self, m: &ZoomMiss, status: String) {
        self.misses.push(ZoomMiss {
            status,
            first_failed: self.today.clone(),
            ..m.clone()
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn miss(
        &mut self,
        kind: &str,
        user: &str,
        mid: &str,
        uuid: &str,
        from: &str,
        to: &str,
        status: String,
    ) {
        if kind == "instances" {
            self.failed_meetings.insert(mid.to_string());
        }
        self.misses.push(ZoomMiss {
            kind: kind.into(),
            user_id: user.into(),
            meeting_id: mid.into(),
            uuid: uuid.into(),
            from: from.into(),
            to: to.into(),
            first_failed: self.today.clone(),
            status,
        });
    }
}

/// 要約の読み取りの結果
enum Summary {
    Text(String),
    NotFound,
    Failed(String),
}

/// 要約を読み、読もうとした数と読めなかった数を数える
async fn read_summary<G: ZoomGet>(z: &G, uuid: &str, reads: &mut Reads) -> Summary {
    reads.summaries_attempted += 1;
    let got = summary_overview(z, uuid).await;
    if matches!(got, Summary::Failed(_)) {
        reads.summaries_failed += 1;
    }
    got
}

/// 会議の AI Companion の要約の概要
async fn summary_overview<G: ZoomGet>(z: &G, uuid: &str) -> Summary {
    match z
        .zget(&format!(
            "/meetings/{}/meeting_summary",
            ledger::encode_uuid(uuid)
        ))
        .await
    {
        Ok((200, v)) => Summary::Text(
            Some(py_str(v.get("summary_overview").unwrap_or(&Value::Null)))
                .filter(|t| t != "None")
                .unwrap_or_default(),
        ),
        Ok((404, _)) => Summary::NotFound,
        Ok((st, _)) => Summary::Failed(st.to_string()),
        Err(e) => Summary::Failed(err_status(&e)),
    }
}

fn in_windows(day: &str, windows: &[(String, String)]) -> bool {
    windows
        .iter()
        .any(|(f, t)| f.as_str() <= day && day <= t.as_str())
}

fn meeting_row(u: &Value, uuid: &str, start_jst: &str, topic: &str, mid: &str) -> Value {
    json!({"uuid": uuid, "uuid_key": ledger::uuid_key(uuid), "start_jst": start_jst,
        "topic": topic, "meeting_id": mid, "host_id": s(u, "id"), "host_email": s(u, "email"),
        "host_name": format!("{}{}", s(u, "last_name"), s(u, "first_name")),
        "host_last": s(u, "last_name"), "host_first": s(u, "first_name")})
}

/// 1 つの会議の開いた回のうち、期間に入る回を行にする。404 は数だけ、ほかの失敗は `reads` に残す
#[allow(clippy::too_many_arguments)]
async fn read_instances<G: ZoomGet>(
    z: &G,
    u: &Value,
    mid: &str,
    topic: &str,
    windows: &[(String, String)],
    reads: &mut Reads,
    rows: &mut Vec<Value>,
    seen: &mut std::collections::HashSet<String>,
) -> bool {
    let from = windows
        .iter()
        .map(|w| w.0.clone())
        .min()
        .unwrap_or_default();
    let to = windows
        .iter()
        .map(|w| w.1.clone())
        .max()
        .unwrap_or_default();
    reads.instances_attempted += 1;
    let v = match z.zget(&format!("/past_meetings/{mid}/instances")).await {
        Ok((200, v)) => v,
        Ok((404, _)) => {
            reads.meeting_not_found += 1;
            return false;
        }
        Ok((st, _)) => {
            reads.instances_failed += 1;
            reads.miss(
                "instances",
                &s(u, "id"),
                mid,
                "",
                &from,
                &to,
                st.to_string(),
            );
            return false;
        }
        Err(e) => {
            reads.instances_failed += 1;
            reads.miss(
                "instances",
                &s(u, "id"),
                mid,
                "",
                &from,
                &to,
                err_status(&e),
            );
            return false;
        }
    };
    for i in v
        .get("meetings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let start = ledger::to_jst(&s(i, "start_time"));
        let day: String = start.chars().take(10).collect();
        let uuid = s(i, "uuid");
        if uuid.is_empty() || !in_windows(&day, windows) {
            continue;
        }
        if seen.insert(uuid.clone()) {
            rows.push(meeting_row(u, &uuid, &start, topic, mid));
        }
    }
    true
}

/// 1 人の会議の一覧を読み、期間に入る開いた回を行にする。一覧が読めなければ `reads` に残して次の人へ進む
/// (429・500 番台・401・通信の失敗でも止めない)。`windows` は今回の期間と、前の回に一覧が読めなかった期間
async fn read_user<G: ZoomGet>(
    z: &G,
    u: &Value,
    windows: &[(String, String)],
    reads: &mut Reads,
    rows: &mut Vec<Value>,
    seen: &mut std::collections::HashSet<String>,
) {
    let uid = s(u, "id");
    reads.users_attempted += 1;
    let first = windows
        .iter()
        .map(|w| w.0.clone())
        .min()
        .unwrap_or_default();
    let lo = NaiveDate::parse_from_str(&first, "%Y-%m-%d")
        .map(|d| (d - chrono::Duration::days(1)).to_string())
        .unwrap_or(first);
    let mut ids: Vec<(String, String)> = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..MEETING_PAGES {
        let mut path = format!("/users/{uid}/meetings?type=previous_meetings&page_size=300");
        if let Some(t) = &token {
            path.push_str(&format!("&next_page_token={}", urlencoding::encode(t)));
        }
        let failed = match z.zget(&path).await {
            Ok((200, v)) => {
                if token.is_none() {
                    reads.lists_read += 1;
                }
                for m in v
                    .get("meetings")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let start = s(m, "start_time");
                    // 繰り返し・個人の会議室は予定の日が古いままなので、開いた回を必ず見る
                    let recurring =
                        matches!(m.get("type").and_then(Value::as_i64), Some(3 | 4 | 8));
                    let day: String = ledger::to_jst(&start).chars().take(10).collect();
                    if recurring || start.is_empty() || day >= lo {
                        let id = py_str(m.get("id").unwrap_or(&Value::Null));
                        if !ids.iter().any(|(k, _)| *k == id) {
                            ids.push((id, s(m, "topic")));
                        }
                    }
                }
                match v.get("next_page_token").and_then(Value::as_str) {
                    Some(t) if !t.is_empty() => {
                        token = Some(t.to_string());
                        continue;
                    }
                    _ => break,
                }
            }
            Ok((404, _)) => {
                reads.list_not_found += 1;
                break;
            }
            Ok((st, _)) => st.to_string(),
            Err(e) => err_status(&e),
        };
        // 一覧が途中までしか読めなければ、読めた分は使い、期間ごと次の回の読み直しに回す
        for (f, t) in windows {
            reads.miss("meeting_list", &uid, "", "", f, t, failed.clone());
        }
        break;
    }
    for (mid, topic) in ids {
        read_instances(z, u, &mid, &topic, windows, reads, rows, seen).await;
    }
}

/// 設定した部署の人が期間内に開いた会議を、録画の有無を問わず 1 回 = 1 行で返す (Python の `held_meetings`)。
/// 会議の一覧・開いた回が読めなかったところは飛ばさずに `reads` に残す
pub async fn held_meetings<G: ZoomGet>(
    z: &G,
    users: &[Value],
    frm: &str,
    to: &str,
    reads: &mut Reads,
) -> Vec<Value> {
    held_meetings_with(z, users, frm, to, &Default::default(), reads).await
}

/// `held_meetings` に、人ごとの前の回に一覧が読めなかった期間を足して読む
async fn held_meetings_with<G: ZoomGet>(
    z: &G,
    users: &[Value],
    frm: &str,
    to: &str,
    extra: &std::collections::HashMap<String, Vec<(String, String)>>,
    reads: &mut Reads,
) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for u in users {
        let mut windows = vec![(frm.to_string(), to.to_string())];
        windows.extend(extra.get(&s(u, "id")).cloned().unwrap_or_default());
        read_user(z, u, &windows, reads, &mut rows, &mut seen).await;
    }
    rows
}

/// 前の回に読めなかった開いた回・要約を、その会議・その回だけ読み直す。
/// 一覧の読み直しは `held_meetings_with` の中で、その人の一覧を読むときに一緒に行う
async fn retry_misses<G: ZoomGet>(
    z: &G,
    users: &[Value],
    kept: &[ZoomMiss],
    reads: &mut Reads,
    rows: &mut Vec<Value>,
    gave_up: &mut Vec<ZoomMiss>,
) {
    let mut seen: std::collections::HashSet<String> = rows.iter().map(|r| s(r, "uuid")).collect();
    for m in kept {
        if m.kind == "meeting_list" {
            continue;
        }
        let Some(u) = users.iter().find(|u| s(u, "id") == m.user_id) else {
            // 部署から外れた人は読めないのであきらめる
            gave_up.push(m.clone());
            continue;
        };
        let window = [(m.from.clone(), m.to.clone())];
        match m.kind.as_str() {
            "instances" => {
                if reads.failed_meetings.contains(&m.meeting_id) {
                    // 今回のふつうの読みで同じ会議が読めず、もう残してある
                    continue;
                }
                let topic = match z.zget(&format!("/past_meetings/{}", m.meeting_id)).await {
                    Ok((200, v)) => s(&v, "topic"),
                    Ok((404, _)) => {
                        reads.meeting_not_found += 1;
                        continue;
                    }
                    Ok((st, _)) => {
                        reads.again(m, st.to_string());
                        continue;
                    }
                    Err(e) => {
                        reads.again(m, err_status(&e));
                        continue;
                    }
                };
                read_instances(z, u, &m.meeting_id, &topic, &window, reads, rows, &mut seen).await;
            }
            "summary" => {
                if seen.contains(&m.uuid) {
                    // 今回の期間に入っている回。要約はこのあとふつうに読む
                    continue;
                }
                let v = match z
                    .zget(&format!("/past_meetings/{}", ledger::encode_uuid(&m.uuid)))
                    .await
                {
                    Ok((200, v)) => v,
                    Ok((404, _)) => {
                        reads.meeting_not_found += 1;
                        continue;
                    }
                    Ok((st, _)) => {
                        reads.again(m, st.to_string());
                        continue;
                    }
                    Err(e) => {
                        reads.again(m, err_status(&e));
                        continue;
                    }
                };
                let start = ledger::to_jst(&s(&v, "start_time"));
                seen.insert(m.uuid.clone());
                rows.push(meeting_row(
                    u,
                    &m.uuid,
                    &start,
                    &s(&v, "topic"),
                    &m.meeting_id,
                ));
            }
            _ => {}
        }
    }
}

/// 録画の台帳で分かったこと (社内MTG かどうか) を、開いた回に写す
pub fn merge_ledger(rows: &mut [Value], ledger_rows: &[Value]) {
    let kinds: std::collections::HashMap<String, Value> = ledger_rows
        .iter()
        .filter_map(|r| Some((s(r, "uuid"), r.get("kind")?.clone())))
        .collect();
    for r in rows.iter_mut() {
        if let Some(k) = kinds.get(&s(r, "uuid")) {
            r["kind"] = k.clone();
        }
    }
}

/// 初回MTGらしい回 (Python の `first_candidates`)。`found_by` に件名 (topic) か要約 (summary) かを入れる。
/// 要約が読めなかった回は `reads` に残す (次の回でその回の要約だけ読み直す)。
/// 件名に手がかりの無い会議の要約が 404 なら、数だけ残す
pub async fn first_candidates<G: ZoomGet>(z: &G, rows: &[Value], reads: &mut Reads) -> Vec<Value> {
    let mut out = Vec::new();
    for r in rows {
        match first_by_topic(r) {
            FirstCheck::Topic => {
                let mut c = r.clone();
                c["found_by"] = json!("topic");
                out.push(c);
            }
            FirstCheck::AskSummary => {
                let text = match read_summary(z, &s(r, "uuid"), reads).await {
                    Summary::Text(t) => t,
                    Summary::NotFound => {
                        reads.summary_not_found_no_hint += 1;
                        continue;
                    }
                    Summary::Failed(status) => {
                        miss_summary(reads, r, status);
                        continue;
                    }
                };
                if first_by_summary(&text) {
                    let mut c = r.clone();
                    c["found_by"] = json!("summary");
                    c["summary_text"] = json!(text);
                    out.push(c);
                }
            }
            FirstCheck::No => {}
        }
    }
    out
}

fn miss_summary(reads: &mut Reads, r: &Value, status: String) {
    let day: String = s(r, "start_jst").chars().take(10).collect();
    reads.miss(
        "summary",
        &s(r, "host_id"),
        &s(r, "meeting_id"),
        &s(r, "uuid"),
        &day,
        &day,
        status,
    );
}

// ------------------------------------------------------------------ 読んだ目標を整える

static HANGUL: LazyLock<Regex> = LazyLock::new(|| rx(r"[ᄀ-ᇿ㄰-㆏가-힯]+"));

/// 日本語以外の文字 (ハングル) を落とす (Python の `clean`)
fn clean(v: Option<&Value>) -> String {
    let t = match v {
        Some(x) if truthy(x) => py_str(x),
        _ => String::new(),
    };
    strip(&HANGUL.replace_all(&t, "")).to_string()
}

/// 区分を ideal / minimum / unclassified にそろえる (Python の `kind_of`)
pub fn kind_of(v: Option<&Value>) -> &'static str {
    let t = match v {
        Some(x) if truthy(x) => py_str(x),
        _ => String::new(),
    };
    let t = strip(&nfkc(&t)).to_lowercase();
    if let Some(k) = KINDS.iter().find(|k| **k == t) {
        return k;
    }
    if ["unclassified", "区分不明", "不明"]
        .iter()
        .any(|w| t.contains(w))
    {
        return "unclassified";
    }
    let words: [(&str, &[&str]); 2] = [
        ("ideal", &["ideal", "マインド", "理想", "ストレッチ"]),
        (
            "minimum",
            &["minimum", "コミット", "前進", "最低", "ミニマム", "マスト"],
        ),
    ];
    let hits: Vec<&str> = words
        .iter()
        .filter(|(_, ws)| ws.iter().any(|w| t.contains(w)))
        .map(|(k, _)| *k)
        .collect();
    if hits.len() == 1 {
        if hits[0] == "ideal" {
            "ideal"
        } else {
            "minimum"
        }
    } else {
        "unclassified"
    }
}

static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"^(毎月|月あたり|月間|月|毎年|年間|年あたり|年|毎週|週間|週あたり|週)?([0-9]+(?:\.[0-9]+)?)(?:[〜~～-]([0-9]+(?:\.[0-9]+)?))?(件|名|人)(?:以上|以下)?(?:/(月|年|週)|(月あたり|年あたり|週あたり))?$",
    )
});

/// 単純な数・範囲と期間を読む (Python の `_goal_number`)
fn goal_number(target: &str) -> Option<(f64, f64, String)> {
    let t = WS.replace_all(&nfkc(target), "").into_owned();
    let m = NUMBER.captures(&t)?;
    let g = |i: usize| m.get(i).map(|x| x.as_str()).unwrap_or("");
    let suffix = if !g(5).is_empty() {
        g(5).to_string()
    } else {
        g(6).strip_suffix("あたり").unwrap_or(g(6)).to_string()
    };
    let p = g(1);
    let p = p.strip_prefix('毎').unwrap_or(p);
    let p = p.strip_suffix("あたり").unwrap_or(p);
    let period = p.strip_suffix('間').unwrap_or(p).to_string();
    if !period.is_empty() && !suffix.is_empty() && period != suffix {
        return None;
    }
    let low: f64 = g(2).parse().ok()?;
    let high: f64 = if g(3).is_empty() {
        low
    } else {
        g(3).parse().ok()?
    };
    if low > high {
        return None;
    }
    Some((low, high, if period.is_empty() { suffix } else { period }))
}

/// 対象と指標 (Python の `_goal_scope`)
fn goal_scope(g: &Map<String, Value>) -> Option<(String, String)> {
    let what = WS
        .replace_all(&s(&Value::Object(g.clone()), "what"), "")
        .into_owned();
    let metrics: Vec<&str> = ["応募", "面接", "採用"]
        .into_iter()
        .filter(|m| what.contains(m))
        .collect();
    let given = s(&Value::Object(g.clone()), "metric");
    let metric = if !given.is_empty() {
        given
    } else if metrics.len() == 1 {
        metrics[0].to_string()
    } else {
        String::new()
    };
    if !["応募", "面接", "採用"].contains(&metric.as_str()) {
        return None;
    }
    let subject = s(&Value::Object(g.clone()), "subject");
    if !subject.is_empty() {
        return Some((norm_topic(&subject), metric));
    }
    let re = Regex::new(&format!(
        "^(.*?){}(?:数|人数)?(?:を)?(?:集める|確保する|行う|実施する|する)?$",
        regex::escape(&metric)
    ))
    .ok()?;
    let c = re.captures(&what)?;
    let head = c.get(1).map(|x| x.as_str()).unwrap_or("");
    Some((head.trim_end_matches(['の', 'を']).to_string(), metric))
}

/// コミット目標 > マインド目標、面接 > 応募を注記する (入れ替えない。Python の `check_goal_numbers`)
fn check_goal_numbers(goals: &mut [Map<String, Value>]) -> Vec<String> {
    let n = goals.len();
    let mut flag = vec![false; n];
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (&goals[i], &goals[j]);
            let (sa, sb) = (goal_scope(a), goal_scope(b));
            let (na, nb) = (
                goal_number(&s(&Value::Object(a.clone()), "target")),
                goal_number(&s(&Value::Object(b.clone()), "target")),
            );
            let (Some(sa), Some(sb), Some(na), Some(nb)) = (sa, sb, na, nb) else {
                continue;
            };
            let (ka, kb) = (
                s(&Value::Object(a.clone()), "kind"),
                s(&Value::Object(b.clone()), "kind"),
            );
            if sa.0 != sb.0
                || s(&Value::Object(a.clone()), "by_when")
                    != s(&Value::Object(b.clone()), "by_when")
                || na.2 != nb.2
            {
                continue;
            }
            let pair = |x: &str, y: &str| {
                let mut v = [x, y];
                v.sort();
                v == ["ideal", "minimum"]
            };
            let mut hl: Option<((f64, f64), (f64, f64))> = None;
            if sa.1 == sb.1 && pair(&ka, &kb) {
                hl = Some(if ka == "minimum" {
                    ((na.0, na.1), (nb.0, nb.1))
                } else {
                    ((nb.0, nb.1), (na.0, na.1))
                });
            } else if ka == kb && (ka == "ideal" || ka == "minimum") && {
                let mut v = [sa.1.as_str(), sb.1.as_str()];
                v.sort();
                v == ["応募", "面接"]
            } {
                hl = Some(if sa.1 == "面接" {
                    ((na.0, na.1), (nb.0, nb.1))
                } else {
                    ((nb.0, nb.1), (na.0, na.1))
                });
            }
            if let Some((h, l)) = hl {
                if h.0 > l.0 || h.1 > l.1 {
                    flag[i] = true;
                    flag[j] = true;
                    for k in [i, j] {
                        let notes = goals[k].entry("notes").or_insert_with(|| json!([]));
                        if let Some(a) = notes.as_array_mut() {
                            if !a.iter().any(|x| x.as_str() == Some(NUMBER_ORDER_NOTE)) {
                                a.push(json!(NUMBER_ORDER_NOTE));
                            }
                        }
                    }
                }
            }
        }
    }
    let any = goals.iter().any(|g| {
        g.get("notes")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(NUMBER_ORDER_NOTE)))
    });
    if any {
        vec![NUMBER_ORDER_NOTE.to_string()]
    } else {
        Vec::new()
    }
}

/// 形を揃える。いつまでが空なら契約期間中、何をするかが空の目標は捨てる (Python の `normalize`)
pub fn normalize(out: &Map<String, Value>) -> Map<String, Value> {
    let period = clean(out.get("contract_period"));
    let mut goals: Vec<Map<String, Value>> = Vec::new();
    let items = match out.get("goals") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    for g in &items {
        let Some(g) = g.as_object() else { continue };
        let what = clean(g.get("what"));
        if what.is_empty() {
            continue;
        }
        let kind = kind_of(g.get("kind"));
        let by_when = match clean(g.get("by_when")) {
            b if !b.is_empty() => b,
            _ if !period.is_empty() => format!("{DEFAULT_BY_WHEN}（{period}）"),
            _ => DEFAULT_BY_WHEN.to_string(),
        };
        let pick = |k: &str, ok: &[&str], dflt: &str| -> Value {
            match g.get(k).and_then(Value::as_str) {
                Some(v) if ok.contains(&v) => json!(v),
                _ => json!(dflt),
            }
        };
        let evidence: Vec<Value> = match g.get("evidence") {
            Some(Value::Array(a)) => a
                .iter()
                .filter(|v| v.is_boolean() || v.as_i64().is_some())
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let mut m = Map::new();
        m.insert("kind".into(), json!(kind));
        m.insert("label".into(), json!(label(kind)));
        m.insert("what".into(), json!(what));
        m.insert("target".into(), json!(clean(g.get("target"))));
        m.insert("by_when".into(), json!(by_when));
        m.insert("subject".into(), json!(clean(g.get("subject"))));
        m.insert("metric".into(), json!(clean(g.get("metric"))));
        m.insert(
            "source".into(),
            pick("source", &["slide", "talk", "both"], "talk"),
        );
        m.insert("evidence".into(), Value::Array(evidence));
        m.insert("evidence_text".into(), json!(clean(g.get("evidence_text"))));
        m.insert(
            "customer_agreed".into(),
            g.get("customer_agreed")
                .filter(|v| v.is_boolean())
                .cloned()
                .unwrap_or(Value::Null),
        );
        m.insert(
            "confidence".into(),
            pick("confidence", &["high", "mid", "low"], "low"),
        );
        goals.push(m);
    }
    let notes = check_goal_numbers(&mut goals);
    let mut r = Map::new();
    r.insert("contract_period".into(), json!(period));
    r.insert(
        "goals".into(),
        Value::Array(goals.into_iter().map(Value::Object).collect()),
    );
    r.insert("model_notes".into(), json!(clean(out.get("notes"))));
    r.insert("notes".into(), json!(notes));
    r
}

fn goals_of(r: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    r.get("goals")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect()
}

fn all_unclassified(r: &Map<String, Value>) -> bool {
    let g = goals_of(r);
    g.len() >= 2
        && g.iter()
            .all(|x| x.get("kind").and_then(Value::as_str) == Some("unclassified"))
}

/// 取れた具合 (Python の `status`)
pub fn status(r: &Map<String, Value>) -> &'static str {
    let g = goals_of(r);
    let has = |k: &str| {
        g.iter()
            .any(|x| x.get("kind").and_then(Value::as_str) == Some(k))
    };
    if has("ideal") && has("minimum") {
        "両方取れた"
    } else if !g.is_empty() {
        "一部だけ取れた"
    } else {
        "取れなかった"
    }
}

/// 空でない行に番号を付ける (行はそのまま。Python の `first_mtg_goals.numbered`)
fn numbered(text: &str) -> String {
    text.lines()
        .filter(|l| !strip(l).is_empty())
        .enumerate()
        .map(|(i, l)| format!("[{}] {l}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 目標を読む指示の文 (Python の `extract` の parts。資料は使わない)
pub fn extract_prompt(talk: &str, talk_kind: &str, meeting_date: &str) -> String {
    let mut p = EXTRACT_PROMPT.replace(
        "{meeting_date}",
        if meeting_date.is_empty() {
            "不明"
        } else {
            meeting_date
        },
    );
    if !talk.is_empty() {
        let label = match talk_kind {
            "transcript" => "Zoom の文字起こし",
            "asr" => "録音の音声認識 (話者の付け方は粗い)",
            _ => "Zoom AI Companion の要約 (発言番号なし)",
        };
        let body = if talk_kind == "summary" {
            talk.to_string()
        } else {
            numbered(talk)
        };
        p.push_str(&format!("\n## 会話 ({label})\n{body}\n"));
    }
    p
}

/// 目標を読む (Python の `extract`)。MiniMax が答えなければ None
async fn extract(
    mm: &MiniMax,
    talk: &str,
    talk_kind: &str,
    date: &str,
) -> Option<Map<String, Value>> {
    let prompt = extract_prompt(talk, talk_kind, date);
    let out = mm.call_text_json(&prompt, TIMEOUT, MAX_TOKENS).await?;
    let first = normalize(&out);
    if all_unclassified(&first) {
        if let Some(again) = mm
            .call_text_json(&format!("{prompt}{KIND_RETRY_NOTE}"), TIMEOUT, MAX_TOKENS)
            .await
        {
            let mut second = normalize(&again);
            if goals_of(&second)
                .iter()
                .any(|g| g.get("kind").and_then(Value::as_str) != Some("unclassified"))
            {
                if let Some(a) = second.get_mut("notes").and_then(Value::as_array_mut) {
                    a.push(json!("区分が全部「区分不明」だったので読み直しました"));
                }
                return Some(second);
            }
        }
    }
    Some(first)
}

// ------------------------------------------------------------------ 会話を読む (Zoom)

fn pick_file<'a>(files: &'a [Value], types: &[&str]) -> Option<&'a Value> {
    types.iter().find_map(|t| {
        files
            .iter()
            .find(|f| s(f, "recording_type") == *t || s(f, "file_type") == *t)
    })
}

/// 会話の文と種類 (transcript|summary|none)、注記 (Python の `read_talk`。録音の音声認識は使わない)
async fn read_talk(z: &ledger::Z<'_>, group: &[&Value]) -> (String, &'static str, Vec<String>) {
    let mut notes = Vec::new();
    let mut texts = Vec::new();
    let mut any_files = false;
    for r in group {
        let uuid = s(r, "uuid");
        let Ok((200, v)) = z
            .get(&format!(
                "/meetings/{}/recordings",
                ledger::encode_uuid(&uuid)
            ))
            .await
        else {
            continue;
        };
        let files = v
            .get("recording_files")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        any_files |= !files.is_empty();
        let Some(f) = pick_file(&files, &["TRANSCRIPT", "audio_transcript"]) else {
            continue;
        };
        z.requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok((_, Some(t))) = z.zoom.download_text(&s(f, "download_url")).await {
            let text = crate::deal_note::zoom::vtt_to_text(&t);
            if !strip(&text).is_empty() {
                texts.push(text);
            }
        }
    }
    if !texts.is_empty() {
        return (texts.join("\n"), "transcript", notes);
    }
    notes.push(NO_TRANSCRIPT.to_string());
    if !any_files {
        notes.push(NO_RECORDING.to_string());
    }
    let mut sums = Vec::new();
    for r in group {
        let uuid = s(r, "uuid");
        if let Ok((200, v)) = z
            .get(&format!(
                "/meetings/{}/meeting_summary",
                ledger::encode_uuid(&uuid)
            ))
            .await
        {
            if truthy(v.get("summary_content").unwrap_or(&Value::Null)) {
                sums.push(v);
            }
        }
    }
    if sums.is_empty() {
        return (String::new(), "none", notes);
    }
    for v in &sums {
        if let Some(c) = summary_coverage(v) {
            if c < 0.8 {
                notes.push(format!(
                    "AI Companion の要約は会議の {:.0}% の時間しか覆っていません",
                    c * 100.0
                ));
            }
        }
    }
    notes.push("Zoom の AI Companion の要約を使いました".to_string());
    let talk = sums
        .iter()
        .map(|v| py_str(v.get("summary_content").unwrap_or(&Value::Null)))
        .collect::<Vec<_>>()
        .join("\n\n");
    (talk, "summary", notes)
}

/// AI Companion の要約が会議のどれだけの時間を覆っているか (0〜1)
fn summary_coverage(v: &Value) -> Option<f64> {
    let t = |k: &str| chrono::DateTime::parse_from_rfc3339(&s(v, k).replace('Z', "+00:00")).ok();
    let (a, b, c, d) = (
        t("summary_start_time")?,
        t("summary_end_time")?,
        t("meeting_start_time")?,
        t("meeting_end_time")?,
    );
    let whole = (d - c).num_milliseconds() as f64;
    (whole != 0.0).then(|| (b - a).num_milliseconds() as f64 / whole)
}

/// 1 回分を読む (Python の `process`。画面の資料は使わない)。会話から読めなければ「会話からは読めなかった」を残す
pub async fn process(z: &ledger::Z<'_>, mm: &MiniMax, group: &[&Value]) -> Map<String, Value> {
    let head = group[0];
    let (talk, kind, mut notes) = read_talk(z, group).await;
    notes.push(NO_SLIDE.to_string());
    let date: String = s(head, "start_jst").chars().take(10).collect();
    let result = if talk.is_empty() {
        notes.push(NOT_READ.to_string());
        normalize(&Map::new())
    } else {
        match extract(mm, &talk, kind, &date).await {
            Some(r) => r,
            None => {
                notes.push(format!("{NOT_READ}（MiniMax が目標を返しませんでした）"));
                normalize(&Map::new())
            }
        }
    };
    if !talk.is_empty()
        && goals_of(&result).is_empty()
        && !notes.iter().any(|n| n.starts_with(NOT_READ))
    {
        notes.push(NOT_READ.to_string());
    }
    let sources: Vec<&str> = if kind == "none" { vec![] } else { vec![kind] };
    let mut all_notes: Vec<Value> = notes.into_iter().map(Value::String).collect();
    all_notes.extend(
        result
            .get("notes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    );
    let st = status(&result);
    let mut out = Map::new();
    out.insert(
        "uuids".into(),
        json!(group.iter().map(|r| s(r, "uuid")).collect::<Vec<_>>()),
    );
    for k in ["topic", "start_jst", "host_email", "host_name"] {
        out.insert(k.into(), head.get(k).cloned().unwrap_or(Value::Null));
    }
    out.insert("sources".into(), json!(sources));
    out.insert("slide".into(), Value::Null);
    for (k, v) in result {
        out.insert(k, v);
    }
    out.insert("notes".into(), Value::Array(all_notes));
    out.insert("status".into(), json!(st));
    out.insert(
        "extracted_at".into(),
        json!((chrono::Utc::now() + chrono::Duration::hours(9))
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string()),
    );
    out
}

// ------------------------------------------------------------------ 取引と保存の値

/// 一行の目標 (画面の goalLine と同じ形。Python の `goal_line`)
pub fn goal_line(g: &Value) -> String {
    let target = strip(&s(g, "target")).to_string();
    let by = strip(&s(g, "by_when")).to_string();
    format!(
        "{}{}／{}",
        strip(&s(g, "what")),
        if target.is_empty() {
            String::new()
        } else {
            format!("（{target}）")
        },
        if by.is_empty() {
            DEFAULT_BY_WHEN.to_string()
        } else {
            by
        }
    )
}

pub fn goals_text(goals: &[Value], kind: &str) -> String {
    goals
        .iter()
        .filter(|g| s(g, "kind") == kind)
        .map(goal_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 取引に入れる 3 項目 (Python の `draft_payload`)
pub fn draft_payload(r: &Map<String, Value>) -> Map<String, Value> {
    let keys = [
        "kind", "what", "target", "by_when", "label", "subject", "metric", "notes",
    ];
    let goals: Vec<Value> = goals_of(r)
        .into_iter()
        .map(|g| {
            Value::Object(
                keys.iter()
                    .filter_map(|k| g.get(*k).map(|v| (k.to_string(), v.clone())))
                    .collect(),
            )
        })
        .collect();
    let get = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
    let data = json!({
        "v": 1, "status": "draft", "goals": goals, "notes": get("notes"),
        "meeting": {"start_jst": get("start_jst"), "topic": get("topic"), "sources": get("sources"), "notes": get("notes")},
        "extracted_at": get("extracted_at"),
    });
    let mut m = Map::new();
    m.insert(PROP_IDEAL.into(), json!(goals_text(&goals, "ideal")));
    m.insert(PROP_MINIMUM.into(), json!(goals_text(&goals, "minimum")));
    m.insert(
        PROP_DATA.into(),
        json!(crate::consulting_sync::pyfmt::py_dumps(&data)),
    );
    m
}

fn prop(p: &Value, k: &str) -> String {
    strip(&s(p, k)).to_string()
}

/// 取引の今の値に書いてよいか。空か、まだ人が触っていない案だけ (Python の `may_write`)
pub fn may_write(current: &Value) -> (bool, &'static str) {
    let (i, m, d) = (
        prop(current, PROP_IDEAL),
        prop(current, PROP_MINIMUM),
        prop(current, PROP_DATA),
    );
    if i.is_empty() && m.is_empty() && d.is_empty() {
        return (true, "空でした");
    }
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&d) else {
        return (
            false,
            "目標がすでに入っています (データが読めないため触りません)",
        );
    };
    if data.get("status").and_then(Value::as_str) != Some("draft") {
        return (false, "担当者が確定した目標があるため書きません");
    }
    let goals = data
        .get("goals")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if goals_text(&goals, "ideal") != i || goals_text(&goals, "minimum") != m {
        return (false, "HubSpot で目標の文が直されているため書きません");
    }
    (true, "まだ確かめられていない案を新しい案に置き換えます")
}

fn draft_meeting_start(p: &Value) -> String {
    serde_json::from_str::<Value>(&s(p, PROP_DATA))
        .ok()
        .and_then(|d| d.pointer("/meeting/start_jst").map(|v| py_str(v)))
        .filter(|v| v != "None")
        .unwrap_or_default()
}

fn has_transcript_draft(p: &Value) -> bool {
    serde_json::from_str::<Value>(&s(p, PROP_DATA))
        .ok()
        .is_some_and(|d| {
            s(&d, "status") == "draft"
                && d.get("goals").is_some_and(truthy)
                && d.pointer("/meeting/sources")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("transcript")))
        })
}

/// 夜の段で読み直さない理由。読み直すなら空 (Python の `nightly_skip_reason`)
pub fn nightly_skip_reason(p: &Value, group_start: &str, has_transcript_now: bool) -> &'static str {
    if [PROP_IDEAL, PROP_MINIMUM, PROP_DATA]
        .iter()
        .all(|k| prop(p, k).is_empty())
    {
        return "";
    }
    if !may_write(p).0 {
        return "確定・手直し済み";
    }
    let drafted = draft_meeting_start(p);
    if !drafted.is_empty() && drafted.as_str() > group_start {
        return "より新しい会議の案がある";
    }
    if !drafted.is_empty() && drafted.as_str() < group_start {
        return "";
    }
    if has_transcript_draft(p) {
        return "文字起こし由来の案がある";
    }
    if !has_transcript_now {
        return "文字起こしがまだ無い";
    }
    ""
}

/// 取引に別の会議の案があれば、上書きしない理由 (2026-12-25 PR #740 のレビュー「あとの会議の案が前の案を消しうる」)。
/// 前の案は取引に残し、あとの会議は `RunOutcome::skipped` に理由と両方の会議の日を出す。
/// 同じ会議の案 (案の会議の日が `group_start` と同じ) は、文字起こしが後から出たときに読み直せるよう対象にしない。
/// 確定・手直し済みの取引は `may_write` で止まるので、ここでは見ない。`nightly_skip_reason` (Python と同じ決まり) は変えない
pub fn previous_draft_reason(p: &Value, group_start: &str) -> Option<String> {
    if [PROP_IDEAL, PROP_MINIMUM, PROP_DATA]
        .iter()
        .all(|k| prop(p, k).is_empty())
        || !may_write(p).0
    {
        return None;
    }
    let drafted = draft_meeting_start(p);
    if drafted == group_start {
        return None;
    }
    Some(if drafted.is_empty() {
        format!(
            "取引に会議の日が分からない案があるため、{group_start} の会議の案では上書きしません"
        )
    } else {
        format!("取引に {drafted} の会議の案があるため、{group_start} の会議の案では上書きしません")
    })
}

/// HubSpot の日付を YYYY-MM-DD に (Python の `_date`)
fn hs_date(v: &str) -> String {
    if v.len() >= 10 && v.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(ms) = v.parse::<i64>() {
            if let Some(t) = chrono::DateTime::from_timestamp_millis(ms) {
                return t.format("%Y-%m-%d").to_string();
            }
        }
    }
    v.chars().take(10).collect()
}

/// 会社名と取引名が同じ会社か (Python の `same_company`)
pub fn same_company(company: &str, dealname: &str) -> bool {
    let (k, dk) = (dl_key_of(company), dl_key_of(dealname));
    let kc = key_core(&k);
    let (lk, ld) = (k.chars().count(), dk.chars().count());
    !k.is_empty()
        && (dk == k
            || (ld >= 4
                && lk >= 4
                && (dk.contains(&k) || k.contains(&dk))
                && lk.min(ld) as f64 / lk.max(ld) as f64 >= 0.5)
            || (kc.chars().count() >= 3 && key_core(&dk) == kc))
}

static PARENS: LazyLock<Regex> = LazyLock::new(|| rx(r"[(（][^)）]*[)）]"));
static SPLIT: LazyLock<Regex> = LazyLock::new(|| rx(r"[・/／:：|｜、,．.\-–—＿_\s　]+"));

/// 検索に投げる語 (Python の `deal_link.search_terms`)
pub fn search_terms(company: &str) -> Vec<String> {
    let t = DL_CORP.replace_all(&nfkc(company), " ").into_owned();
    let t = PARENS.replace_all(&t, " ").into_owned();
    let mut out: Vec<String> = Vec::new();
    let whole = DL_NOISE.replace_all(&t, "").into_owned();
    if whole.chars().count() >= 3 {
        out.push(whole.chars().take(20).collect());
    }
    let toks: Vec<String> = SPLIT
        .split(&t)
        .filter(|x| !x.is_empty())
        .map(|x| DL_NOISE.replace_all(x, "").into_owned())
        .filter(|x| x.chars().count() >= 2)
        .collect();
    if !toks.is_empty() {
        let mut longest = &toks[0];
        for x in &toks {
            if x.chars().count() > longest.chars().count() {
                longest = x;
            }
        }
        for c in [longest, &toks[0]] {
            let c: String = c.chars().take(20).collect();
            if !out.contains(&c) {
                out.push(c);
            }
        }
    }
    out.truncate(3);
    out
}

/// 会議の日を契約期間に含む取引が 1 件ならそれ (契約開始前 60 日以内も含める。Python の `choose_deal`)
pub fn choose_deal(deals: &[Value], mtg_date: &str) -> (Option<Value>, String) {
    let covers = |d: &Value| {
        let p = d.get("properties").cloned().unwrap_or(json!({}));
        let start = hs_date(&s(&p, "contract_start_date"));
        let end = hs_date(&s(&p, "contract_expiration_date"));
        let Ok(st) = NaiveDate::parse_from_str(&start, "%Y-%m-%d") else {
            return false;
        };
        let early = (st - chrono::Duration::days(60))
            .format("%Y-%m-%d")
            .to_string();
        early.as_str() <= mtg_date && (end.is_empty() || mtg_date <= end.as_str())
    };
    let hit: Vec<&Value> = deals.iter().filter(|d| covers(d)).collect();
    if hit.len() == 1 {
        return (Some(hit[0].clone()), "契約期間で 1 件に決まりました".into());
    }
    if deals.is_empty() {
        return (
            None,
            "納品管理に同じ会社の取引が見つかりませんでした".into(),
        );
    }
    if hit.is_empty() {
        return (
            None,
            format!(
                "同じ会社の取引が {} 件ありますが、MTG の日を契約期間に含むものがありません",
                deals.len()
            ),
        );
    }
    (
        None,
        format!(
            "MTG の日を契約期間に含む取引が {} 件あり、1 件に決められません",
            hit.len()
        ),
    )
}

/// 件名の会社名で納品管理の取引を探す (読むだけ。Python の `find_deal`)
pub async fn find_deal(
    client: &HubSpotClient,
    topic: &str,
    mtg_date: &str,
) -> Result<(Option<Value>, String), String> {
    find_deal_by_company(client, &company_from_topic(topic), mtg_date).await
}

/// 会社名で納品管理の取引を探す (読むだけ)
pub async fn find_deal_by_company(
    client: &HubSpotClient,
    company: &str,
    mtg_date: &str,
) -> Result<(Option<Value>, String), String> {
    let company = company.to_string();
    let mut found: Vec<(String, Value)> = Vec::new();
    for term in search_terms(&company) {
        let body = json!({"query": term, "limit": 100, "properties": DEAL_PROPS,
            "filterGroups": [{"filters": [{"propertyName": "pipeline", "operator": "IN", "values": DELIVERY_PIPELINES}]}]});
        let j = client
            .search("deals", body)
            .await
            .map_err(|e| e.to_string())?;
        for d in j
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let name = d
                .pointer("/properties/dealname")
                .map(py_str)
                .unwrap_or_default();
            if same_company(&company, &name) {
                let id = s(d, "id");
                match found.iter_mut().find(|(k, _)| *k == id) {
                    Some(x) => x.1 = d.clone(),
                    None => found.push((id, d.clone())),
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let deals: Vec<Value> = found.into_iter().map(|(_, d)| d).collect();
    Ok(choose_deal(&deals, mtg_date))
}

// ------------------------------------------------------------------ 担当者の取引から決める (Python の PR #31)

static NAME_HEAD: LazyLock<Regex> = LazyLock::new(|| rx(r"[＿_\s（(]"));
/// 要約の中を探す社名の鍵の最短の文字数
const MIN_KEY_CHARS: usize = 3;
/// 担当者の取引を読む上限 (1 ページ 200 件 × 20 = 4,000 件)。読み切れなければ決めない
const HOST_DEAL_PAGES: usize = 20;

/// 取引名から、要約の中を探す会社名の鍵 (拠点を落としたもの・＿の前の社名。Python の `company_keys`)
pub fn company_keys(dealname: &str) -> Vec<String> {
    let base = DL_PREFIX.replace(&nfkc(dealname), "").into_owned();
    let head = NAME_HEAD.split(&base).next().unwrap_or("").to_string();
    let mut keys = Vec::new();
    for k in [key_core(&dl_key_of(dealname)), dl_key_of(&head)] {
        // 2 文字の鍵は別の語の中で当たる (「サン」が「サンプル」の中で当たる等) ので使わない
        if k.chars().count() >= MIN_KEY_CHARS && !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

/// 会議が契約の始まりの前 60 日〜後 45 日にあるか。要約だけで初回と見た回の取り違えを防ぐ (Python の `near_start`)
pub fn near_start(deal: &Value, mtg_date: &str) -> bool {
    let start = hs_date(
        &deal
            .pointer("/properties/contract_start_date")
            .map(py_str)
            .unwrap_or_default(),
    );
    let Ok(st) = NaiveDate::parse_from_str(&start, "%Y-%m-%d") else {
        return false;
    };
    let lo = (st - chrono::Duration::days(60)).to_string();
    let hi = (st + chrono::Duration::days(45)).to_string();
    lo.as_str() <= mtg_date && mtg_date <= hi.as_str()
}

/// 件名を、かっこの中の文字も残して社名の鍵の形にする (`dl_key_of` は頭の【】を中身ごと落とすため)
fn topic_key(topic: &str) -> String {
    dl_key_of(&BRACKET_MARKS.replace_all(&nfkc(topic), " "))
}

fn deal_name(d: &Value) -> String {
    d.pointer("/properties/dealname")
        .map(py_str)
        .unwrap_or_default()
}

/// 担当者の取引のうち、契約の始まりが近く、社名が出るものが 1 件ならそれ (Python の `choose_by_host`)。
/// `topic` は件名に会社名があるときの件名 (無ければ空)。空でなければ、取引の社名の鍵が**件名**に出る取引だけを候補にする
/// (要約に出た別の会社の事例などで、別の会社の取引に決めないため)。空なら件名と要約の文 (`text`) で探す。
/// 1 件に絞れても、同じ会社の取引が担当者に 2 件以上あれば決めない (2026-12-25 PR #740 のレビュー)
fn choose_by_host(
    deals: &[Value],
    mtg_date: &str,
    text: &str,
    topic: &str,
) -> (Option<Value>, String) {
    let hits_in = |key: &str| -> Vec<&Value> {
        deals
            .iter()
            .filter(|d| {
                near_start(d, mtg_date)
                    && company_keys(&deal_name(d))
                        .iter()
                        .any(|k| key.contains(k.as_str()))
            })
            .collect()
    };
    let hit = if topic.is_empty() {
        hits_in(&dl_key_of(text))
    } else {
        hits_in(&topic_key(topic))
    };
    match hit.len() {
        1 => {
            let keys = company_keys(&deal_name(hit[0]));
            let same = deals
                .iter()
                .filter(|d| company_keys(&deal_name(d)).iter().any(|k| keys.contains(k)))
                .count();
            if same >= 2 {
                return (
                    None,
                    format!(
                        "担当者の取引に同じ会社の取引が {same} 件あり、担当者の取引からは決めません"
                    ),
                );
            }
            (
                Some(hit[0].clone()),
                "担当者の取引のうち、契約の始まりが近く社名が出るもので 1 件に決まりました".into(),
            )
        }
        0 if !topic.is_empty() && !hits_in(&dl_key_of(text)).is_empty() => (
            None,
            "担当者の取引に件名の会社の取引が無く、要約に出た別の会社の取引には決めません".into(),
        ),
        0 => (
            None,
            "担当者の取引に、契約の始まりが近く社名が出るものがありません".into(),
        ),
        n => (
            None,
            format!("担当者の取引で当てはまるものが {n} 件あり、1 件に決められません"),
        ),
    }
}

/// 検索の続き (`paging.next.after`) を最後まで読む。`max_pages` で読み切れなければ None (途中までで決めない)
pub async fn read_all_pages<F, Fut>(
    mut fetch: F,
    max_pages: usize,
) -> Result<Option<Vec<Value>>, String>
where
    F: FnMut(Option<String>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let mut out = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..max_pages {
        let j = fetch(after.take()).await?;
        out.extend(
            j.get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .cloned(),
        );
        match j.pointer("/paging/next/after") {
            Some(Value::String(a)) if !a.is_empty() => after = Some(a.clone()),
            Some(Value::Number(n)) => after = Some(n.to_string()),
            _ => return Ok(Some(out)),
        }
    }
    Ok(None)
}

/// 担当者 (コンサル担当) の納品管理の取引から探す (読むだけ。Python の `find_deal_by_host`)。
/// 要約の文 (`text`) で探すのはこの関数と `choose_by_host` だけで、どちらも外からは呼べない。
/// 呼ぶのは `link_meeting` だけで、`link_company` が「会社名が無い」と返したときだけ `topic` を空にして要約で探す
async fn find_deal_by_host(
    client: &HubSpotClient,
    host_email: &str,
    mtg_date: &str,
    text: &str,
    topic: &str,
) -> Result<(Option<Value>, String), String> {
    let Some(owner) = client
        .owner_by_email(host_email)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok((None, "担当者が HubSpot に見つかりませんでした".into()));
    };
    // 100 件で切らずに全部読む (担当した取引が 100 件を超える人がいる。2026-12-25 PR #740 のレビュー)
    let fetch = |after: Option<String>| {
        let mut body = json!({"limit": 200, "properties": DEAL_PROPS,
            "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
            "filterGroups": [{"filters": [
            {"propertyName": "pipeline", "operator": "IN", "values": DELIVERY_PIPELINES},
            {"propertyName": "consultant", "operator": "EQ", "value": owner.id}]}]});
        if let Some(a) = after {
            body["after"] = json!(a);
        }
        async move {
            client
                .search("deals", body)
                .await
                .map_err(|e| e.to_string())
        }
    };
    let Some(deals) = read_all_pages(fetch, HOST_DEAL_PAGES).await? else {
        return Ok((
            None,
            format!(
                "担当者の取引が {} 件を超えて読み切れないため決めません",
                HOST_DEAL_PAGES * 200
            ),
        ));
    };
    Ok(choose_by_host(&deals, mtg_date, text, topic))
}

/// 件名から初回の言葉を外す (会社名を取り出す前に。Python の `link_meeting` の前半)
pub fn topic_without_first_words(topic: &str) -> String {
    FIRST_WORDS
        .replace_all(&FIRST_PHRASE.replace_all(topic, " "), " ")
        .into_owned()
}

static BRACKET_MARKS: LazyLock<Regex> = LazyLock::new(|| rx(r"[【】\[\]<>＜＞「」『』〔〕(（)）]"));
/// 件名の中で、会社名でないと分かっている語 (この一覧だけで決める)。語は件名を記号・空白で切ったひと続きの文字で比べ、
/// その全体がこの語の並びだけでできているときに外す。迷う語は入れない (入れなければ「会社名がある」として決めない側に倒れる)
static NOT_COMPANY: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r"(?i)^(?:",
        // 初回の言葉
        r"初回|キックオフ|kickoff|顔合わせ|",
        // 会議の呼び方
        r"mtg|meeting|ミーティング|お?打ち?合わ?せ|面談|定例|オンライン|zoom|web|会議|ご?挨拶|ご?相談|再送|",
        // 日時
        r"[0-9]+(?:年|月|日|時|分|秒|h|min)?|午前|午後|",
        // 「○○さんのZoomミーティング」から名前と既定の語を外した残り
        r"さんの|の",
        r")+$"
    ))
});
/// 曜日 (1 語のときだけ外す)
static WEEKDAY: LazyLock<Regex> = LazyLock::new(|| rx(r"^[月火水木金土日](?:曜日?)?$"));
/// 語の終わりの敬称
static HONORIFIC_TAIL: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?:様|さま|さん|御中|殿|氏|各位)+$"));
/// 語の区切り (文字と数字でないもの全部。記号・かっこ・空白)
static NOT_LETTER: LazyLock<Regex> = LazyLock::new(|| rx(r"[^\p{L}\p{N}]+"));

/// 件名から、会社名でないと分かっている語・敬称・記号を外して残る語
pub fn company_words(topic: &str) -> Vec<String> {
    NOT_LETTER
        .split(&nfkc(topic))
        .map(|w| HONORIFIC_TAIL.replace(w, "").into_owned())
        .filter(|w| !w.is_empty() && !NOT_COMPANY.is_match(w) && !WEEKDAY.is_match(w))
        .collect()
}

/// 件名の会社名の分かり方
#[derive(Debug, PartialEq, Eq)]
pub enum TopicCompany {
    /// 件名に会社名が無いと言い切れる (残る語が無い)
    None,
    /// 件名の会社名
    Name(String),
    /// 語が残るが、会社名を取り出せない (決めない)
    Unreadable,
}

/// 件名の会社名 (2026-12-25 PR #740 のレビュー)。要約の文だけで取引を探してよいのは、
/// 初回の言葉・会議の呼び方・日時・記号・敬称を外して何も残らない件名だけ。
/// 1 語でも残れば、かっこの有無にかかわらず会社名があるものとして扱う。知らない形は決めない側に倒す
pub fn topic_company(topic: &str) -> TopicCompany {
    let t = topic_without_first_words(&nfkc(topic));
    let c = company_from_topic(&t);
    if !c.is_empty() && !company_words(&c).is_empty() {
        // #31 と同じ取り出し方で会社名が取れた
        return TopicCompany::Name(c);
    }
    let words = company_words(&t);
    if words.is_empty() {
        return TopicCompany::None;
    }
    let c = company_from_topic(&words.join(" "));
    if c.is_empty() {
        TopicCompany::Unreadable
    } else {
        TopicCompany::Name(c)
    }
}

/// 取引を決めるときの件名の会社名。**要約の文だけで取引を探す道へは、ここで `TopicCompany::None` が返ったときだけ入る**
/// (入り口はこの 1 か所)。Zoom の既定の件名の語 (「Zoomミーティング」・個人の会議室) は、語そのものと
/// 担当者 (会議を開いた人) の名前を外してから、ほかの件名と同じ `topic_company` の決まりに通す。
/// 外して何も残らないときだけ「会社名が無い」になり、会社名・ほかの人の名前が残れば会社名があるものとして扱う
/// (2026-12-25 PR #740 のレビュー「サンプル急便様 初回Zoomミーティング」)
pub fn link_company(topic: &str, host_last: &str, host_first: &str) -> TopicCompany {
    let mut t = nfkc(topic);
    if GENERIC_TOPIC.is_match(&t) {
        t = GENERIC_TOPIC.replace_all(&t, " ").into_owned();
        let (last, first) = (nfkc(host_last), nfkc(host_first));
        let mut names: Vec<String> = vec![
            format!("{last}{first}"),
            format!("{first}{last}"),
            last,
            first,
        ];
        names.retain(|n| !n.trim().is_empty());
        for n in names {
            t = t.replace(&n, " ");
        }
    }
    topic_company(&t)
}

/// 会議の行から `link_company` を呼ぶ
fn link_company_of(r: &Value) -> TopicCompany {
    link_company(&s(r, "topic"), &s(r, "host_last"), &s(r, "host_first"))
}

/// 件名の会社名で探し、決まらなければ担当者の取引から探す (Python の `link_meeting`)。
/// 件名に会社名があれば、担当者の取引も件名に社名が出るものだけを候補にする。
/// 要約を読む必要があって読めなければ、決めずに `reads` に残す
pub async fn link_meeting<G: ZoomGet>(
    client: &HubSpotClient,
    z: &G,
    r: &Value,
    reads: &mut Reads,
) -> Result<(Option<Value>, String), String> {
    let date: String = s(r, "start_jst").chars().take(10).collect();
    let topic = s(r, "topic");
    // 要約の文だけで探す道へ入るかは、この 1 か所で決める
    let company = link_company_of(r);
    let mut deal = None;
    let mut tried = false;
    let mut why = "件名に会社名がありません".to_string();
    match &company {
        TopicCompany::Unreadable => {
            return Ok((
                None,
                "件名に会社名らしい文字がありますが、会社名を取り出せないため決めません".into(),
            ))
        }
        TopicCompany::Name(c) => {
            if !tried {
                reads.hubspot_tried += 1;
                tried = true;
            }
            (deal, why) = find_deal_by_company(client, c, &date).await?
        }
        TopicCompany::None => {}
    }
    let host = s(r, "host_email");
    if deal.is_some() || host.is_empty() {
        return Ok((deal, why));
    }
    let (text, topic_for_match) = if matches!(company, TopicCompany::Name(_)) {
        (topic.clone(), topic.clone())
    } else {
        let summary = match r.get("summary_text").and_then(Value::as_str) {
            Some(t) => t.to_string(),
            None => match read_summary(z, &s(r, "uuid"), reads).await {
                Summary::Text(t) => t,
                Summary::NotFound => String::new(),
                Summary::Failed(status) => {
                    miss_summary(reads, r, status);
                    return Ok((
                        None,
                        format!("{why} / 要約を読めなかったため決めません (次の回で読み直します)"),
                    ));
                }
            },
        };
        (format!("{topic} {summary}"), String::new())
    };
    // HubSpot を読んだ会議を 1 回だけ数える (全部読めなければ run を失敗にする)
    if !tried {
        reads.hubspot_tried += 1;
    }
    let (found, why2) = find_deal_by_host(client, &host, &date, &text, &topic_for_match).await?;
    Ok(match found {
        Some(d) => (Some(d), why2),
        None => (None, format!("{why} / {why2}")),
    })
}

// ------------------------------------------------------------------ 書く口 (C6 では止めてある)

/// C6 では書かない (2026-12-25 調整役「書く口は初めから止めた設定にして、設定を入れても書く前に止まる」)。
/// 書けるようにするには、この定数を変えたうえで設定を入れる
const WRITES_ALLOWED_IN_THIS_BUILD: bool = false;
pub const WRITE_ENV: &str = "CONSULTING_FIRST_MTG_GOALS_WRITE";

/// 書いてよいか。書かないなら理由
pub fn write_gate() -> Result<(), &'static str> {
    if std::env::var(WRITE_ENV).ok().as_deref() != Some("1") {
        return Err("書く設定が入っていません");
    }
    if !WRITES_ALLOWED_IN_THIS_BUILD {
        return Err("この版では HubSpot に書きません (C6)");
    }
    Ok(())
}

/// 取引を決め、書けるかを確かめる (Python の `apply_to_hubspot`)。`write` は止めの関門を通ったときだけ呼ぶ
pub fn plan_write<W>(
    r: &Map<String, Value>,
    deal: Option<&Value>,
    why: &str,
    write: W,
) -> Map<String, Value>
where
    W: FnOnce(&str, Map<String, Value>) -> Result<(), String>,
{
    let mut out = Map::new();
    out.insert(
        "deal_id".into(),
        deal.map(|d| json!(s(d, "id"))).unwrap_or(Value::Null),
    );
    out.insert(
        "dealname".into(),
        deal.and_then(|d| d.pointer("/properties/dealname").cloned())
            .unwrap_or(Value::Null),
    );
    out.insert("link_note".into(), json!(why));
    let (written, note) = decide(r, deal, write);
    out.insert("written".into(), json!(written));
    out.insert("write_note".into(), json!(note));
    out
}

fn decide<W>(r: &Map<String, Value>, deal: Option<&Value>, write: W) -> (bool, String)
where
    W: FnOnce(&str, Map<String, Value>) -> Result<(), String>,
{
    let Some(deal) = deal else {
        return (false, "取引が決まらないため書きませんでした".into());
    };
    if goals_of(r).is_empty() {
        return (false, "目標が取れなかったため書きませんでした".into());
    }
    let props = deal.get("properties").cloned().unwrap_or(json!({}));
    let (ok, note) = may_write(&props);
    if !ok {
        return (false, note.into());
    }
    if let Some(why) = previous_draft_reason(&props, &s(&Value::Object(r.clone()), "start_jst")) {
        return (false, why);
    }
    if let Err(why) = write_gate() {
        return (false, format!("書ける状態です（{note}）。{why}"));
    }
    let drafted = draft_meeting_start(&props);
    if !drafted.is_empty() && drafted > s(&Value::Object(r.clone()), "start_jst") {
        return (false, "より新しい会議の案があるため書きません".into());
    }
    match write(&s(deal, "id"), draft_payload(r)) {
        Ok(()) => (true, note.into()),
        Err(e) => (false, format!("書けませんでした ({e})")),
    }
}

/// `run` の結果。読んだ回と、見つけたが読まなかった回の理由。
/// `results` には件名・主催者の名前・取引名・目標が入るので、丸ごとログに出さない
#[derive(Debug, Default)]
pub struct RunOutcome {
    /// 期間内に開いた会議の回の数
    pub held: usize,
    /// そのうち初回MTGらしい回の数
    pub first: usize,
    /// 読んだ組 (取引が決まり、読み直す理由がある組)
    pub results: Vec<Map<String, Value>>,
    /// 読まなかった組の先頭の回の UUID と理由
    pub skipped: Vec<(String, String)>,
    /// Zoom を読めなかったところ (前の回から続くものは最初の期間と日のまま)。次の `run` の `carry` に渡すと読み直す
    pub zoom_misses: Vec<ZoomMiss>,
    /// 最初に失敗してから `RETRY_DAYS` たった・人が部署から外れたため、読み直しをあきらめたところ
    pub zoom_gave_up: Vec<ZoomMiss>,
    /// 会議の一覧が 404 だった人の数 (何度読んでも変わらないので読み直さない)
    pub list_not_found: usize,
    /// 開いた回・回の詳細が 404 だった会議の数 (同上)
    pub meeting_not_found: usize,
    /// 件名に手がかりの無い会議で、要約が 404 だった数 (要約が無いのか読めないのかは見分けられない)
    pub summary_not_found_no_hint: usize,
    /// 会議の一覧を読もうとした人の数
    pub users_attempted: usize,
    /// 会議の一覧を読めた人の数 (0 人なら `run` は失敗を返す)
    pub lists_read: usize,
    /// HubSpot で取引を探した会議の数と、そのうち HubSpot を読めなかった数 (全部なら `run` は失敗を返す)
    pub hubspot_tried: usize,
    pub hubspot_failed: usize,
    /// 開いた回の一覧・要約を読もうとした数と、そのうち読めなかった数 (全部読めなければ `run` は失敗を返す)
    pub instances_attempted: usize,
    pub instances_failed: usize,
    pub summaries_attempted: usize,
    pub summaries_failed: usize,
}

/// 組を古い会議から並べ、同じ取引の 2 組目以降に、先に読む組の会議の日を付ける。
/// 同じ取引に当たった組は先の 1 組だけを読み、あとの組で前の案を消さない (2026-12-25 PR #740 のレビュー)
pub fn order_per_deal<D: Fn(&Value) -> Option<String>>(
    groups: Vec<Vec<&Value>>,
    deal_of: D,
) -> Vec<(Vec<&Value>, Option<String>)> {
    let mut groups = groups;
    groups.sort_by_key(|g| s(g[0], "start_jst"));
    let mut first: std::collections::HashMap<String, String> = Default::default();
    groups
        .into_iter()
        .map(|g| {
            let earlier = deal_of(g[0]).and_then(|id| match first.get(&id) {
                Some(start) => Some(start.clone()),
                None => {
                    first.insert(id, s(g[0], "start_jst"));
                    None
                }
            });
            (g, earlier)
        })
        .collect()
}

/// 書かずに終えた結果の欄 (`plan_write` と同じ形)
fn not_written(deal: &Value, why: &str, note: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("deal_id".into(), json!(s(deal, "id")));
    out.insert(
        "dealname".into(),
        deal.pointer("/properties/dealname")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert("link_note".into(), json!(why));
    out.insert("written".into(), json!(false));
    out.insert("write_note".into(), json!(note));
    out
}

/// `collect_meetings` の結果
pub struct Collected {
    /// 開いた回 (読み直しで見つかった回も含む)
    pub rows: Vec<Value>,
    /// Zoom の読み取りの記録 (このあと要約の読み取りでも足す)
    pub reads: Reads,
    /// 前の回から読み直したもの (`carry_forward` で最初の期間と日を引き継ぐのに使う)
    pub kept: Vec<ZoomMiss>,
    /// 読み直しをあきらめたもの
    pub gave_up: Vec<ZoomMiss>,
}

/// 直近 7 日に開いた会議と、前の回に読めなかった会議・回を読む (`run` の前半。Zoom の失敗では止まらない)
pub async fn collect_meetings<G: ZoomGet>(
    z: &G,
    users: &[Value],
    today: NaiveDate,
    carry: &[ZoomMiss],
) -> Collected {
    let frm = (today - chrono::Duration::days(6)).to_string();
    let to = today.to_string();
    let mut reads = Reads::new(today);
    let (kept, mut gave_up) = split_carry(carry, today);
    let mut extra: std::collections::HashMap<String, Vec<(String, String)>> = Default::default();
    for m in kept.iter().filter(|m| m.kind == "meeting_list") {
        if users.iter().any(|u| s(u, "id") == m.user_id) {
            extra
                .entry(m.user_id.clone())
                .or_default()
                .push((m.from.clone(), m.to.clone()));
        } else {
            gave_up.push(m.clone());
        }
    }
    let mut rows = held_meetings_with(z, users, &frm, &to, &extra, &mut reads).await;
    retry_misses(z, users, &kept, &mut reads, &mut rows, &mut gave_up).await;
    Collected {
        rows,
        reads,
        kept,
        gave_up,
    }
}

/// `run` を失敗として返すとき。`outcome` にはそこまでに分かったこと (`zoom_misses` など) が入る。
/// 呼ぶ側は失敗でも `outcome.zoom_misses` を次の回に渡す
#[derive(Debug)]
pub struct RunFailed {
    pub reason: String,
    pub outcome: RunOutcome,
}

/// `find_and_link` の結果
pub struct Linked {
    /// 初回MTGらしい回
    pub cands: Vec<Value>,
    /// 回の UUID → (決まった取引, 理由)
    pub links: std::collections::HashMap<String, (Option<Value>, String)>,
    /// 数と読めなかったところを入れた結果 (`results`・`skipped` はまだ空)
    pub out: RunOutcome,
}

/// 読めなかった開いた回・要約の状態を、回数つきで並べる (例: 「429 が 3 回」)
fn status_counts(misses: &[ZoomMiss], kind: &str) -> String {
    let mut by: BTreeMap<String, usize> = BTreeMap::new();
    for m in misses.iter().filter(|m| m.kind == kind) {
        *by.entry(m.status.clone()).or_default() += 1;
    }
    by.iter()
        .map(|(st, n)| format!("{st} が {n} 回"))
        .collect::<Vec<_>>()
        .join("・")
}

/// 読めなかった会議の一覧の状態を、人数つきで並べる (例: 「401 が 3 人・429 が 1 人」)
fn list_status_counts(misses: &[ZoomMiss]) -> String {
    let mut by: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    for m in misses.iter().filter(|m| m.kind == "meeting_list") {
        by.entry(m.status.clone())
            .or_default()
            .insert(m.user_id.clone());
    }
    by.iter()
        .map(|(st, us)| format!("{st} が {} 人", us.len()))
        .collect::<Vec<_>>()
        .join("・")
}

/// 会議を見つけて取引を決めるまで (`run` の前半。読み取りだけ)。
/// 読もうとした人がいるのに会議の一覧を読めた人が 0 人のとき、HubSpot で取引を探した会議が全部 HubSpot を
/// 読めなかったときは、静かな日と見分けがつかないので失敗として返す (2026-12-25 PR #740 のレビュー)
pub async fn find_and_link<G: ZoomGet>(
    client: &HubSpotClient,
    z: &G,
    users: &[Value],
    ledger_rows: &[Value],
    today: NaiveDate,
    carry: &[ZoomMiss],
) -> Result<Linked, Box<RunFailed>> {
    let Collected {
        mut rows,
        mut reads,
        kept,
        gave_up,
    } = collect_meetings(z, users, today, carry).await;
    let outcome =
        |reads: &mut Reads, rows: usize, first: usize, gave_up: Vec<ZoomMiss>| RunOutcome {
            held: rows,
            first,
            zoom_misses: carry_forward(&kept, std::mem::take(&mut reads.misses)),
            zoom_gave_up: gave_up,
            list_not_found: reads.list_not_found,
            meeting_not_found: reads.meeting_not_found,
            summary_not_found_no_hint: reads.summary_not_found_no_hint,
            users_attempted: reads.users_attempted,
            lists_read: reads.lists_read,
            hubspot_tried: reads.hubspot_tried,
            hubspot_failed: reads.hubspot_failed,
            instances_attempted: reads.instances_attempted,
            instances_failed: reads.instances_failed,
            summaries_attempted: reads.summaries_attempted,
            summaries_failed: reads.summaries_failed,
            ..Default::default()
        };
    if reads.users_attempted > 0 && reads.lists_read == 0 {
        let mut statuses = list_status_counts(&reads.misses);
        if reads.list_not_found > 0 {
            if !statuses.is_empty() {
                statuses.push('・');
            }
            statuses.push_str(&format!("404 が {} 人", reads.list_not_found));
        }
        return Err(Box::new(RunFailed {
            reason: format!(
                "会議の一覧を読めた人が 0 人でした (読もうとした {} 人。{statuses})",
                reads.users_attempted
            ),
            outcome: outcome(&mut reads, rows.len(), 0, gave_up),
        }));
    }
    if reads.instances_attempted > 0 && reads.instances_failed == reads.instances_attempted {
        let statuses = status_counts(&reads.misses, "instances");
        return Err(Box::new(RunFailed {
            reason: format!(
                "会議の一覧は読めましたが、開いた回を読もうとした {} 回が全部読めませんでした ({statuses})",
                reads.instances_attempted
            ),
            outcome: outcome(&mut reads, rows.len(), 0, gave_up),
        }));
    }
    merge_ledger(&mut rows, ledger_rows);
    let cands = first_candidates(z, &rows, &mut reads).await;
    let mut links: std::collections::HashMap<String, (Option<Value>, String)> = Default::default();
    for c in &cands {
        let l = match link_meeting(client, z, c, &mut reads).await {
            Ok(l) => l,
            Err(e) => {
                reads.hubspot_failed += 1;
                (None, format!("取引を探せませんでした ({e})"))
            }
        };
        links.insert(s(c, "uuid"), l);
    }
    let summary_statuses = status_counts(&reads.misses, "summary");
    let out = outcome(&mut reads, rows.len(), cands.len(), gave_up);
    if out.summaries_attempted > 0 && out.summaries_failed == out.summaries_attempted {
        return Err(Box::new(RunFailed {
            reason: format!(
                "要約を読もうとした {} 回が全部読めませんでした ({summary_statuses})",
                out.summaries_attempted
            ),
            outcome: out,
        }));
    }
    if out.hubspot_tried > 0 && out.hubspot_failed == out.hubspot_tried {
        return Err(Box::new(RunFailed {
            reason: format!(
                "HubSpot で取引を探した {} 回が、全部 HubSpot を読めませんでした",
                out.hubspot_tried
            ),
            outcome: out,
        }));
    }
    Ok(Linked { cands, links, out })
}

/// 直近 7 日に開いた初回MTGを、録画の有無を問わず読む (読み取りだけ。書く口は `write_gate` で止まる)。
/// `users` は `ledger::list_users` で絞った人、`ledger_rows` は録画の台帳 (社内MTG を外すのに使う)、
/// `carry` は前の回の `RunOutcome::zoom_misses` (読めなかった会議・回だけをもう一度読む)。
/// Zoom の読み取りの失敗では止まらない。夜の更新にはつないでいない
pub async fn run(
    client: &HubSpotClient,
    z: &ledger::Z<'_>,
    mm: &MiniMax,
    users: &[Value],
    ledger_rows: &[Value],
    today: NaiveDate,
    carry: &[ZoomMiss],
) -> Result<RunOutcome, Box<RunFailed>> {
    let Linked {
        cands,
        links,
        mut out,
    } = find_and_link(client, z, users, ledger_rows, today, carry).await?;
    let deal_id = |r: &Value| match links.get(&s(r, "uuid")) {
        Some((Some(d), _)) => Some(s(d, "id")),
        _ => None,
    };
    let key = |r: &Value| {
        deal_id(r)
            .unwrap_or_else(|| format!("{}|{}", s(r, "host_email"), norm_topic(&s(r, "topic"))))
    };
    let groups = group_meetings(cands.iter().collect(), key);
    for (g, earlier) in order_per_deal(groups, deal_id) {
        let head = g[0];
        let start = s(head, "start_jst");
        let (deal, why) = links
            .get(&s(head, "uuid"))
            .cloned()
            .unwrap_or((None, String::new()));
        let Some(d) = &deal else {
            out.skipped.push((
                s(head, "uuid"),
                format!("取引が決まらないため読んでいません ({why})"),
            ));
            continue;
        };
        if let Some(e) = earlier {
            out.skipped.push((
                s(head, "uuid"),
                format!(
                    "同じ取引に、先に読む {e} の会議があるため、{start} の会議は読んでいません"
                ),
            ));
            continue;
        }
        let p = d.get("properties").cloned().unwrap_or(json!({}));
        if let Some(why) = previous_draft_reason(&p, &start) {
            out.skipped.push((s(head, "uuid"), why));
            continue;
        }
        let has_now = has_transcript_now(z, &g).await;
        let skip = nightly_skip_reason(&p, &start, has_now);
        if !skip.is_empty() {
            out.skipped.push((s(head, "uuid"), skip.to_string()));
            continue;
        }
        let mut r = process(z, mm, &g).await;
        r.insert(
            "found_by".into(),
            head.get("found_by").cloned().unwrap_or(Value::Null),
        );
        // 読んでいる間に取引が変わることがあるので、書く直前に読み直した値で決める (読むだけ)
        let plan = match client
            .get_object_fresh("deals", &s(d, "id"), &DEAL_PROPS)
            .await
        {
            Ok(rec) => {
                let now = json!({"id": rec.id, "properties": rec.properties});
                plan_write(&r, Some(&now), &why, |_, _| {
                    Err("書く口は止めてあります".into())
                })
            }
            Err(_) => not_written(
                d,
                &why,
                "書く前に取引を読み直せなかったため書きませんでした",
            ),
        };
        for (k, v) in plan {
            r.insert(k, v);
        }
        out.results.push(r);
    }
    Ok(out)
}

async fn has_transcript_now(z: &ledger::Z<'_>, group: &[&Value]) -> bool {
    for r in group {
        if let Ok((200, v)) = z
            .get(&format!(
                "/meetings/{}/recordings",
                ledger::encode_uuid(&s(r, "uuid"))
            ))
            .await
        {
            let files = v
                .get("recording_files")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if pick_file(&files, &["TRANSCRIPT", "audio_transcript"]).is_some() {
                return true;
            }
        }
    }
    false
}

/// 件数の内訳 (Python の `rate`)
pub fn rate(results: &[Map<String, Value>]) -> BTreeMap<&'static str, Value> {
    let n = results.len();
    let st = |r: &Map<String, Value>| {
        r.get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let both = results.iter().filter(|r| st(r) == "両方取れた").count();
    let any = results.iter().filter(|r| st(r) != "取れなかった").count();
    let notread = results
        .iter()
        .filter(|r| {
            r.get("notes").and_then(Value::as_array).is_some_and(|a| {
                a.iter()
                    .any(|x| x.as_str().is_some_and(|t| t.starts_with(NOT_READ)))
            })
        })
        .count();
    let mut m = BTreeMap::new();
    m.insert("meetings", json!(n));
    m.insert("both", json!(both));
    m.insert("any", json!(any));
    m.insert("not_read_from_talk", json!(notread));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 設定を入れても書く前に止まる() {
        let r = normalize(
            json!({"goals": [{"kind": "ideal", "what": "応募を集める", "target": "4件"}]})
                .as_object()
                .unwrap(),
        );
        let deal = json!({"id": "1", "properties": {"dealname": "x"}});
        for set in [None, Some("1")] {
            match set {
                Some(v) => std::env::set_var(WRITE_ENV, v),
                None => std::env::remove_var(WRITE_ENV),
            }
            let mut called = false;
            let out = plan_write(&r, Some(&deal), "", |_, _| {
                called = true;
                Ok(())
            });
            assert!(!called, "書く口を呼んだ ({set:?})");
            assert_eq!(out["written"], json!(false));
            assert!(write_gate().is_err());
        }
        std::env::remove_var(WRITE_ENV);
    }

    #[test]
    fn 目標の文と書いてよいかはpythonと同じ形() {
        let r = normalize(
            json!({"contract_period": "2026/01〜2026/12", "goals": [
                {"kind": "マインド目標", "what": "応募を集める", "target": "4件", "metric": "応募"},
                {"kind": "minimum", "what": "応募を集める", "target": "6件", "metric": "応募"},
                {"kind": "x", "what": " "}]})
            .as_object()
            .unwrap(),
        );
        let goals = r["goals"].as_array().unwrap();
        assert_eq!(goals.len(), 2);
        assert_eq!(goals[0]["by_when"], json!("契約期間中（2026/01〜2026/12）"));
        assert_eq!(r["notes"], json!([NUMBER_ORDER_NOTE]));
        assert_eq!(
            goal_line(&goals[0]),
            "応募を集める（4件）／契約期間中（2026/01〜2026/12）"
        );
        let p = draft_payload(&r);
        let props = Value::Object(p);
        assert_eq!(
            may_write(&props),
            (true, "まだ確かめられていない案を新しい案に置き換えます")
        );
        let mut edited = props.clone();
        edited[PROP_IDEAL] = json!("直した");
        assert!(!may_write(&edited).0);
    }

    // 以下の名前・日付はすべて作り物 (Python の PR #31 の試験の形に合わせた)

    fn mtg(uuid: &str, start: &str, topic: &str) -> Value {
        json!({"uuid": uuid, "uuid_key": uuid, "start_jst": start, "topic": topic, "host_email": "c@example.com"})
    }

    #[test]
    fn 初回の言葉は呼び方を問わない() {
        for topic in [
            "【初回MTG】株式会社サンプル商事御中",
            "サンプル運輸　初回MTG",
            "【初回お打ち合わせ】株式会社サンプル製作所",
            "【初回MT】株式会社サンプル運輸＿東センター",
            "【キックオフ】サンプル物流",
            "ｻﾝﾌﾟﾙ 顔合わせ",
        ] {
            assert!(looks_first(topic, ""), "{topic}");
        }
        assert!(!looks_first("【定期MTG】株式会社サンプル商事御中", ""));
    }

    #[test]
    fn 件名に会社が無い会議だけ要約の冒頭で確かめる() {
        let mut internal = mtg("d", "2026-01-23 11:22", "【初回MTG】ロープレ");
        internal["kind"] = json!("社内MTG");
        let cases = [
            (
                mtg("a", "2026-01-19 17:56", "太郎 山田 さんのZoomミーティング"),
                FirstCheck::AskSummary,
            ),
            (
                mtg("b", "2026-01-19 09:58", "パーソナルミーティングルーム"),
                FirstCheck::AskSummary,
            ),
            (
                mtg("c", "2026-01-21 09:56", "【MTG】株式会社　サンプル館　御中"),
                FirstCheck::No,
            ),
            (internal, FirstCheck::No),
            (
                mtg("e", "2026-01-21 10:00", "サンプル運輸　初回MTG"),
                FirstCheck::Topic,
            ),
        ];
        for (r, want) in cases {
            assert_eq!(first_by_topic(&r), want, "{}", r["topic"]);
        }
        assert!(first_by_summary(
            "この会議は、サンプル産業との採用支援に関する初回ミーティングでした。"
        ));
        assert!(!first_by_summary(
            "定期のミーティングで、配送ドライバーの採用について話し合いました。"
        ));
        // 要約の後ろに出る「初回」(初回の資料など) では初回にしない
        let late = format!(
            "定期の打ち合わせで、{}初回の動画の確認も行った。",
            "応募の状況を確認した。".repeat(20)
        );
        assert!(!first_by_summary(&late));
    }

    fn deal(id: &str, name: &str, start: &str) -> Value {
        json!({"id": id, "properties": {"dealname": name, "contract_start_date": start,
            "contract_expiration_date": "2027-04-30"}})
    }

    #[test]
    fn 担当者の取引は契約の始まりが近く社名が出る1件だけ() {
        let a = deal("1", "サンプル産業株式会社＿本社", "2026-01-08");
        let a2 = deal("2", "サンプル産業株式会社＿第二工場", "2026-01-08");
        let b = deal("3", "株式会社サンプル急便＿東センター", "2026-01-16");
        let old = deal("4", "サブスク継続②＿サンプル通商株式会社", "2025-04-07");
        let text = "サンプル産業との 6 か月の採用支援に関する初回ミーティング";
        let (d, _) = choose_by_host(&[a.clone(), b.clone(), old.clone()], "2026-01-19", text, "");
        assert_eq!(d.unwrap()["id"], json!("1"));
        // 同じ会社の取引が 2 件当たれば決めない (誤った取引に書かない)
        let (d, why) = choose_by_host(&[a, a2, b.clone()], "2026-01-19", text, "");
        assert!(d.is_none());
        assert!(why.contains("2 件"), "{why}");
        // 社名が出ても、契約の始まりから遠い取引には結び付けない
        assert!(
            choose_by_host(&[old], "2026-01-23", "サンプル通商の定期", "")
                .0
                .is_none()
        );
        let (d, _) = choose_by_host(&[b], "2026-01-21", "サンプル急便との採用支援", "");
        assert_eq!(d.unwrap()["id"], json!("3"));
    }

    #[test]
    fn 契約の始まりの前60日から後45日まで() {
        let d = deal("1", "サンプル商事", "2026-03-01");
        assert!(near_start(&d, "2025-12-31"));
        assert!(!near_start(&d, "2025-12-30"));
        assert!(near_start(&d, "2026-04-15"));
        assert!(!near_start(&d, "2026-04-16"));
        assert!(!near_start(&deal("2", "サンプル商事", ""), "2026-03-01"));
    }

    #[test]
    fn 取引名から社名の鍵を作る() {
        assert!(
            company_keys("株式会社サンプル急便＿東センター").contains(&"サンプル急便".to_string())
        );
        assert!(company_keys("サンプル産業株式会社＿本社").contains(&"サンプル産業".to_string()));
        assert!(
            company_keys("サブスク継続①＿株式会社サンプル社 （北営業所）")
                .contains(&"サンプル社".to_string())
        );
    }

    #[test]
    fn 分かれた回は件名でなく取引でまとめる() {
        let rows = [
            mtg("x1", "2026-01-21 09:55", "サンプル急便　初回MTG"),
            mtg("x2", "2026-01-21 10:56", "サンプル急便　初回MTG"),
            mtg("y", "2026-01-19 17:56", "太郎 山田 さんのZoomミーティング"),
            mtg("z", "2026-01-20 10:00", "太郎 山田 さんのZoomミーティング"),
        ];
        let deal_of = |r: &Value| {
            match r["uuid"].as_str().unwrap() {
                "x1" | "x2" => "3",
                "y" => "1",
                _ => "9",
            }
            .to_string()
        };
        let groups = group_meetings(rows.iter().collect(), deal_of);
        let ids: Vec<Vec<&str>> = groups
            .iter()
            .map(|g| g.iter().map(|r| r["uuid"].as_str().unwrap()).collect())
            .collect();
        assert_eq!(ids, vec![vec!["x1", "x2"], vec!["z"], vec!["y"]]);
    }

    #[test]
    fn 台帳の社内mtgを開いた回に写す() {
        let mut rows = vec![
            mtg("a", "2026-01-19 10:00", "【初回MTG】ロープレ"),
            mtg("b", "2026-01-19 11:00", "x"),
        ];
        merge_ledger(&mut rows, &[json!({"uuid": "a", "kind": "社内MTG"})]);
        assert_eq!(first_by_topic(&rows[0]), FirstCheck::No);
        assert!(rows[1].get("kind").is_none());
    }

    #[test]
    fn 件名の初回の言葉を外して会社名を取る() {
        let t = topic_without_first_words("サンプル急便　初回MTG");
        assert_eq!(company_from_topic(&t), "サンプル急便");
        assert!(company_from_topic(&topic_without_first_words("初回MTG")).is_empty());
        assert!(company_from_topic(&topic_without_first_words("【初回お打ち合わせ】")).is_empty());
    }

    #[test]
    fn 会社名から検索の語を作る() {
        assert_eq!(
            // 作り物の名前。期待値は Python の `deal_link.search_terms` で作った
            search_terms("エー・ビー・ケミカル株式会社"),
            vec!["エービーケミカル", "ケミカル", "エー"]
        );
    }

    // ---- 2026-12-25 PR #740 のレビューの 4 点 (名前・日付は作り物)

    fn page(ids: &[&str], after: Option<&str>) -> Value {
        let results: Vec<Value> = ids.iter().map(|i| json!({"id": i})).collect();
        match after {
            Some(a) => json!({"results": results, "paging": {"next": {"after": a}}}),
            None => json!({"results": results}),
        }
    }

    #[tokio::test]
    async fn 担当者の取引は続きを最後まで読む() {
        let pages = [
            page(&["1", "2"], Some("2")),
            page(&["3"], Some("3")),
            page(&["4"], None),
        ];
        let seen = std::sync::Mutex::new(Vec::new());
        let got = read_all_pages(
            |after| {
                seen.lock().unwrap().push(after.clone());
                let i = match after.as_deref() {
                    None => 0,
                    Some("2") => 1,
                    _ => 2,
                };
                let v = pages[i].clone();
                async move { Ok(v) }
            },
            20,
        )
        .await
        .unwrap()
        .unwrap();
        let ids: Vec<&str> = got.iter().map(|d| d["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["1", "2", "3", "4"]);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![None, Some("2".to_string()), Some("3".to_string())]
        );
        // 上限までに読み切れなければ途中までで決めない
        let capped = read_all_pages(|_| async { Ok(page(&["1"], Some("x"))) }, 3)
            .await
            .unwrap();
        assert!(capped.is_none());
        // 読めなければ失敗を返す (黙って途中までにしない)
        let err = read_all_pages(|_| async { Err::<Value, _>("429".to_string()) }, 3).await;
        assert!(err.is_err());
    }

    #[test]
    fn 件名の会社と違う会社の取引には決めない() {
        let x = deal("1", "株式会社サンプル商事＿本社", "2026-01-08");
        let y = deal("2", "株式会社テスト物流＿本社", "2026-01-08");
        let text = "サンプル商事 初回MTG テスト物流での事例を紹介した";
        // 件名の会社の取引があればそれに決まる
        let (d, _) = choose_by_host(&[x, y.clone()], "2026-01-19", text, "サンプル商事");
        assert_eq!(d.unwrap()["id"], json!("1"));
        // 担当者の取引に別の会社しか無ければ、要約に社名が出ても決めない
        let (d, why) = choose_by_host(std::slice::from_ref(&y), "2026-01-19", text, "サンプル商事");
        assert!(d.is_none());
        assert!(why.contains("別の会社"), "{why}");
        // 件名に会社が無いときは、これまでどおり要約の社名で決める
        let (d, _) = choose_by_host(&[y], "2026-01-19", text, "");
        assert_eq!(d.unwrap()["id"], json!("2"));
    }

    #[test]
    fn 二文字の社名は別の語の中で当てない() {
        assert!(company_keys("株式会社サン＿本社").is_empty());
        let short = deal("1", "株式会社サン＿本社", "2026-01-08");
        let (d, _) = choose_by_host(&[short], "2026-01-19", "サンプル様との打ち合わせ", "");
        assert!(d.is_none());
    }

    // ---- 2026-12-25 PR #740 の 2 回目のレビュー (名前・日付・ID は作り物)

    /// 作り物の Zoom の答え (状態と本文、または通信の失敗)
    type Answer<'a> = Result<(u16, Value), &'a str>;

    /// 作り物の Zoom。答えを決めていない道は通信の失敗にする
    struct FakeZoom {
        answers: std::collections::HashMap<String, Result<(u16, Value), String>>,
        paths: std::sync::Mutex<Vec<String>>,
    }

    impl FakeZoom {
        fn new(answers: Vec<(&str, Answer)>) -> Self {
            FakeZoom {
                answers: answers
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.map_err(str::to_string)))
                    .collect(),
                paths: Default::default(),
            }
        }
        fn take_paths(&self) -> Vec<String> {
            std::mem::take(&mut *self.paths.lock().unwrap())
        }
    }

    impl ZoomGet for FakeZoom {
        async fn zget(
            &self,
            path: &str,
        ) -> Result<(u16, Value), crate::crm::talk_review::zoom::ZoomError> {
            self.paths.lock().unwrap().push(path.to_string());
            match self.answers.get(path) {
                Some(Ok(v)) => Ok(v.clone()),
                Some(Err(e)) => Err(crate::crm::talk_review::zoom::ZoomError::Transient(
                    e.clone(),
                )),
                None => Err(crate::crm::talk_review::zoom::ZoomError::Transient(
                    "未設定".into(),
                )),
            }
        }
    }

    fn list_path(user: &str) -> String {
        format!("/users/{user}/meetings?type=previous_meetings&page_size=300")
    }

    fn user(id: &str) -> Value {
        json!({"id": id, "email": format!("{id}@example.com"), "last_name": "山田", "first_name": "太郎"})
    }

    fn meetings(items: &[(&str, i64, &str)]) -> Value {
        let ms: Vec<Value> = items
            .iter()
            .map(|(id, ty, topic)| json!({"id": id, "type": ty, "topic": topic, "start_time": "2025-01-01T00:00:00Z"}))
            .collect();
        json!({"meetings": ms})
    }

    fn instances(items: &[(&str, &str)]) -> Value {
        let ms: Vec<Value> = items
            .iter()
            .map(|(uuid, start)| json!({"uuid": uuid, "start_time": start}))
            .collect();
        json!({"meetings": ms})
    }

    #[tokio::test]
    async fn 会議の一覧が読めない人がいても次の人へ進み404は数だけ残す() {
        let l1 = list_path("u1");
        let l2 = list_path("u2");
        let l3 = list_path("u3");
        let z = FakeZoom::new(vec![
            // 429・500 番台・401・通信の失敗は、どれも 4 回試したあと失敗として返る
            (&l1, Err("http 429")),
            (
                &l2,
                Ok((
                    200,
                    meetings(&[("m1", 8, "サンプル商事 初回MTG"), ("m2", 8, "定例")]),
                )),
            ),
            (
                "/past_meetings/m1/instances",
                Ok((200, instances(&[("uu1", "2026-01-19T01:00:00Z")]))),
            ),
            (
                "/past_meetings/m2/instances",
                Ok((404, json!({"code": 3001}))),
            ),
            (&l3, Ok((404, json!({"code": 1001})))),
        ]);
        let mut reads = Reads::new(NaiveDate::from_ymd_opt(2026, 1, 20).unwrap());
        let rows = held_meetings(
            &z,
            &[user("u1"), user("u2"), user("u3")],
            "2026-01-14",
            "2026-01-20",
            &mut reads,
        )
        .await;
        let uuids: Vec<String> = rows.iter().map(|r| s(r, "uuid")).collect();
        assert_eq!(uuids, vec!["uu1"]);
        assert_eq!(rows[0]["host_id"], json!("u2"));
        assert_eq!(reads.misses.len(), 1);
        let m = &reads.misses[0];
        assert_eq!(
            (m.kind.as_str(), m.user_id.as_str()),
            ("meeting_list", "u1")
        );
        assert_eq!(
            (m.from.as_str(), m.to.as_str()),
            ("2026-01-14", "2026-01-20")
        );
        // 429 と 401 を見分けられるよう、状態の数を残す
        assert_eq!(m.status, "429");
        assert_eq!(reads.list_not_found, 1);
        assert_eq!(reads.meeting_not_found, 1);
        assert_eq!((reads.users_attempted, reads.lists_read), (3, 1));
    }

    #[tokio::test]
    async fn 同じ失敗が15晩続いても間の日を抜かさず14日であきらめる() {
        let l1 = list_path("u1");
        let z = FakeZoom::new(vec![
            (&l1, Ok((200, meetings(&[("m9", 8, "サンプル商事 定例")])))),
            ("/past_meetings/m9/instances", Err("http 500")),
            (
                "/past_meetings/m9",
                Ok((200, json!({"topic": "サンプル商事 定例"}))),
            ),
        ]);
        let users = [user("u1")];
        let day0 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let mut carry: Vec<ZoomMiss> = Vec::new();
        for night in 0..15 {
            let today = day0 + chrono::Duration::days(night);
            let c = collect_meetings(&z, &users, today, &carry).await;
            let paths = z.take_paths();
            // 読むのは一覧と、その会議の開いた回を 1 度だけ (人の会議を全部読み直さない)
            assert_eq!(
                paths
                    .iter()
                    .filter(|p| p.as_str() == "/past_meetings/m9/instances")
                    .count(),
                1,
                "{night} 晩目: {paths:?}"
            );
            carry = carry_forward(&c.kept, c.reads.misses);
            assert_eq!(carry.len(), 1, "{night} 晩目");
            if night < 14 {
                assert!(c.gave_up.is_empty(), "{night} 晩目にあきらめた");
                // 始まりと最初に失敗した日は最初の晩のまま。終わりだけ最後に失敗した日 (今夜) まで伸びるので、
                // 8 晩以上続いても間の日が抜けない
                assert_eq!(
                    (
                        carry[0].from.as_str(),
                        carry[0].to.as_str(),
                        carry[0].first_failed.as_str()
                    ),
                    ("2025-12-26", today.to_string().as_str(), "2026-01-01"),
                    "{night} 晩目"
                );
            } else {
                // 15 晩目 (最初に失敗してから 14 日) であきらめる。終わりは最後に失敗した 14 晩目
                assert_eq!(c.gave_up.len(), 1);
                let g = &c.gave_up[0];
                assert_eq!(
                    (g.from.as_str(), g.to.as_str(), g.first_failed.as_str()),
                    ("2025-12-26", "2026-01-14", "2026-01-01")
                );
                // その晩も読めなければ、新しい失敗として残る
                assert_eq!(carry[0].first_failed, "2026-01-15");
            }
        }
    }

    #[tokio::test]
    async fn 読み直しはその会議と元の期間だけ() {
        let l1 = list_path("u1");
        let z = FakeZoom::new(vec![
            // 今夜は一覧が読め、前の晩に読めなかった期間の回も見つかる
            (&l1, Ok((200, meetings(&[("m5", 8, "テスト物流 初回MTG")])))),
            (
                "/past_meetings/m5/instances",
                Ok((
                    200,
                    instances(&[
                        ("uu5", "2026-01-02T01:00:00Z"),
                        ("uu6", "2026-01-11T01:00:00Z"),
                    ]),
                )),
            ),
            // 前の晩に開いた回が読めなかった会議は、もう一覧に無くてもその会議だけ読む
            (
                "/past_meetings/m9",
                Ok((200, json!({"topic": "サンプル商事 初回MTG"}))),
            ),
            (
                "/past_meetings/m9/instances",
                Ok((200, instances(&[("uu9", "2026-01-03T01:00:00Z")]))),
            ),
        ]);
        let carry = vec![
            ZoomMiss {
                kind: "meeting_list".into(),
                user_id: "u1".into(),
                meeting_id: String::new(),
                uuid: String::new(),
                from: "2025-12-27".into(),
                to: "2026-01-02".into(),
                first_failed: "2026-01-02".into(),
                status: "error".into(),
            },
            ZoomMiss {
                kind: "instances".into(),
                user_id: "u1".into(),
                meeting_id: "m9".into(),
                uuid: String::new(),
                from: "2025-12-29".into(),
                to: "2026-01-04".into(),
                first_failed: "2026-01-04".into(),
                status: "500".into(),
            },
        ];
        let today = NaiveDate::from_ymd_opt(2026, 1, 12).unwrap();
        let c = collect_meetings(&z, &[user("u1")], today, &carry).await;
        let mut uuids: Vec<String> = c.rows.iter().map(|r| s(r, "uuid")).collect();
        uuids.sort();
        assert_eq!(uuids, vec!["uu5", "uu6", "uu9"]);
        let paths = z.take_paths();
        assert_eq!(
            paths,
            vec![
                l1.clone(),
                "/past_meetings/m5/instances".to_string(),
                "/past_meetings/m9".to_string(),
                "/past_meetings/m9/instances".to_string(),
            ]
        );
        assert!(carry_forward(&c.kept, c.reads.misses).is_empty());
        assert!(c.gave_up.is_empty());
    }

    #[tokio::test]
    async fn 要約が読めない回は残し手がかりの無い会議の404は数える() {
        let z = FakeZoom::new(vec![
            (
                "/meetings/uu1/meeting_summary",
                Ok((404, json!({"code": 3001}))),
            ),
            ("/meetings/uu2/meeting_summary", Err("http 503")),
        ]);
        let mut r1 = mtg(
            "uu1",
            "2026-01-19 10:00",
            "太郎 山田 さんのZoomミーティング",
        );
        r1["host_id"] = json!("u1");
        let mut r2 = mtg(
            "uu2",
            "2026-01-19 11:00",
            "太郎 山田 さんのZoomミーティング",
        );
        r2["host_id"] = json!("u1");
        r2["meeting_id"] = json!("m2");
        let mut reads = Reads::new(NaiveDate::from_ymd_opt(2026, 1, 20).unwrap());
        let got = first_candidates(&z, &[r1, r2], &mut reads).await;
        assert!(got.is_empty());
        assert_eq!(reads.summary_not_found_no_hint, 1);
        assert_eq!(reads.misses.len(), 1);
        let m = &reads.misses[0];
        assert_eq!(
            (
                m.kind.as_str(),
                m.uuid.as_str(),
                m.from.as_str(),
                m.to.as_str()
            ),
            ("summary", "uu2", "2026-01-19", "2026-01-19")
        );
    }

    #[test]
    fn 件名のかっこの中の社名で別の会社に決めない() {
        // レビューの作り物の例
        let topic = "【サンプル急便様 初回MTG】";
        assert_eq!(
            topic_company(topic),
            TopicCompany::Name("サンプル急便".into())
        );
        let other = deal("1", "株式会社テスト物流＿本社", "2026-01-08");
        let text = format!("{topic} テスト物流様の事例を紹介した");
        let (d, why) = choose_by_host(std::slice::from_ref(&other), "2026-01-19", &text, topic);
        assert!(d.is_none(), "{why}");
        // 同じ会社の取引なら決まる
        let right = deal("2", "株式会社サンプル急便＿東センター", "2026-01-08");
        let (d, _) = choose_by_host(&[other, right], "2026-01-19", &text, topic);
        assert_eq!(d.unwrap()["id"], json!("2"));
        // かっこの中に人の名前だけでも、会社名があるものとして扱う (要約の文で探さない)
        assert_ne!(topic_company("【初回MTG】（山田氏）"), TopicCompany::None);
        // かっこの中が会議の呼び方だけなら、会社名は無い
        assert_eq!(topic_company("【初回MTG】"), TopicCompany::None);
        assert_eq!(
            topic_company("【初回お打ち合わせ】（オンライン）"),
            TopicCompany::None
        );
    }

    #[test]
    fn 担当者の取引は件名に社名が出るものだけを候補にする() {
        // レビューの作り物の例: 余分な語が付いた件名でも同じ会社の取引に決まる
        let topic = "サンプル急便 採用コンサルティング";
        let east = deal("1", "株式会社サンプル急便＿東センター", "2026-01-08");
        let (d, why) = choose_by_host(std::slice::from_ref(&east), "2026-01-19", topic, topic);
        assert_eq!(d.map(|d| d["id"].clone()), Some(json!("1")), "{why}");
        // 同じ会社の取引が 2 件以上あれば、1 件に絞れても担当者の取引からは決めない
        let west = deal("2", "株式会社サンプル急便＿西センター", "2025-03-01");
        let (d, why) = choose_by_host(&[east, west], "2026-01-19", topic, topic);
        assert!(d.is_none());
        assert!(why.contains("同じ会社の取引が 2 件"), "{why}");
    }

    fn drafted_on(start: &str) -> Value {
        let mut r = normalize(
            json!({"goals": [{"kind": "ideal", "what": "応募を集める", "target": "4件"}]})
                .as_object()
                .unwrap(),
        );
        r.insert("start_jst".into(), json!(start));
        Value::Object(draft_payload(&r))
    }

    #[test]
    fn 前の会議の案がある取引は上書きしない() {
        let p = drafted_on("2026-01-19 10:00");
        let why = previous_draft_reason(&p, "2026-01-26 10:00").unwrap();
        assert!(
            why.contains("2026-01-19 10:00") && why.contains("2026-01-26 10:00"),
            "{why}"
        );
        // より古い会議でも、別の会議の案は消さない
        assert!(previous_draft_reason(&p, "2026-01-12 10:00").is_some());
        // 同じ会議の案は、文字起こしが後から出たときに読み直せる
        assert!(previous_draft_reason(&p, "2026-01-19 10:00").is_none());
        // 空の取引・確定した取引はこの決まりでは見ない
        assert!(previous_draft_reason(&json!({}), "2026-01-26 10:00").is_none());
        let mut confirmed = p.clone();
        confirmed[PROP_IDEAL] = json!("直した");
        assert!(previous_draft_reason(&confirmed, "2026-01-26 10:00").is_none());
        // 書く段でも止まる (書く口を呼ばない)
        let mut r = normalize(
            json!({"goals": [{"kind": "ideal", "what": "面接を増やす", "target": "2件"}]})
                .as_object()
                .unwrap(),
        );
        r.insert("start_jst".into(), json!("2026-01-26 10:00"));
        let deal = json!({"id": "1", "properties": p});
        let mut called = false;
        let out = plan_write(&r, Some(&deal), "", |_, _| {
            called = true;
            Ok(())
        });
        assert!(!called);
        assert_eq!(out["written"], json!(false));
        assert!(out["write_note"]
            .as_str()
            .unwrap()
            .contains("上書きしません"));
    }

    #[test]
    fn 同じ取引に当たった組は古い会議の1組だけ読む() {
        let rows = [
            mtg("new", "2026-01-26 10:00", "サンプル商事　初回MTG"),
            mtg("old", "2026-01-19 10:00", "サンプル商事　初回MTG"),
            mtg("other", "2026-01-21 10:00", "テスト物流　初回MTG"),
        ];
        let groups: Vec<Vec<&Value>> = rows.iter().map(|r| vec![r]).collect();
        let deal_of = |r: &Value| match r["uuid"].as_str().unwrap() {
            "other" => None,
            _ => Some("1".to_string()),
        };
        let got: Vec<(&str, Option<String>)> = order_per_deal(groups, deal_of)
            .into_iter()
            .map(|(g, e)| (g[0]["uuid"].as_str().unwrap(), e))
            .collect();
        assert_eq!(
            got,
            vec![
                ("old", None),
                ("other", None),
                ("new", Some("2026-01-19 10:00".to_string())),
            ]
        );
    }

    // ---- 2026-12-25 PR #740 の 3 回目のレビュー (名前は作り物)

    #[test]
    fn 文字が残る件名は会社名があるものとして扱う() {
        let other = deal("1", "株式会社テスト物流＿本社", "2026-01-08");
        // レビューの表の 6 つの件名。どれも要約に出た別の会社 (テスト物流) には決まらない
        for (topic, company) in [
            ("サンプル急便様 初回MTG", "サンプル急便"),
            ("【初回MTG】サンプル急便様", "サンプル急便"),
            ("サンプル急便さん 初回打ち合わせ", "サンプル急便"),
            ("【サンプル急便様 初回MTG", "サンプル急便"),
            ("【サンプル急便様】初回MTG", "サンプル急便"),
            ("株式会社サンプル急便 初回MTG", "株式会社サンプル急便"),
        ] {
            assert_eq!(
                topic_company(topic),
                TopicCompany::Name(company.into()),
                "{topic}"
            );
            let text = format!("{topic} テスト物流様の事例を紹介した");
            let (d, why) = choose_by_host(std::slice::from_ref(&other), "2026-01-19", &text, topic);
            assert!(d.is_none(), "{topic}: {why}");
        }
        // 敬称なし・人の名前だけ・英字の社名・全角と半角の混在も、会社名がある側に倒す
        for topic in [
            "サンプル急便 初回MTG",
            "山田 初回MTG",
            "山田様 初回MTG",
            "Sample Logistics 初回MTG",
            "ＡＢＣ物流様　初回ＭＴＧ",
            "サンプル急便 初回MTG 11/20 10:00〜 30分",
        ] {
            assert_ne!(topic_company(topic), TopicCompany::None, "{topic}");
        }
        assert_eq!(
            topic_company("ＡＢＣ物流様　初回ＭＴＧ"),
            TopicCompany::Name("ABC物流".into())
        );
        // 決まった語・日時・記号・敬称だけなら、会社名は無い (要約の文で探してよい)
        for topic in [
            "【初回MTG】",
            "初回MTG 11/20 10:00〜 30分",
            "【初回お打ち合わせ】(Web)",
            "キックオフ（水）",
            "初回 Zoom ミーティング",
            "【初回面談】様",
        ] {
            assert_eq!(topic_company(topic), TopicCompany::None, "{topic}");
        }
    }

    /// 使えない番地の HubSpot (読むと必ず失敗する)
    fn dead_hubspot() -> HubSpotClient {
        let opts = crate::hubspot::ClientOptions {
            timeout: Duration::from_secs(2),
            max_retries: 0,
            retry_base_delay: Duration::from_millis(1),
            search_min_interval: Duration::from_millis(1),
            rate_limited_min_wait: Duration::from_millis(1),
        };
        HubSpotClient::new("tok".into(), "http://127.0.0.1:1", opts).unwrap()
    }

    #[tokio::test]
    async fn 一覧を読めた人が0人ならrunは失敗を返す() {
        let (l1, l2) = (list_path("u1"), list_path("u2"));
        let z = FakeZoom::new(vec![(&l1, Err("http 401")), (&l2, Err("http 429"))]);
        let today = NaiveDate::from_ymd_opt(2026, 1, 20).unwrap();
        let err = find_and_link(
            &dead_hubspot(),
            &z,
            &[user("u1"), user("u2")],
            &[],
            today,
            &[],
        )
        .await
        .err()
        .expect("失敗を返す");
        assert!(err.reason.contains("読めた人が 0 人"), "{}", err.reason);
        assert!(
            err.reason.contains("401 が 1 人") && err.reason.contains("429 が 1 人"),
            "{}",
            err.reason
        );
        assert_eq!(
            (err.outcome.users_attempted, err.outcome.lists_read),
            (2, 0)
        );
        // 失敗でも、次の回に読み直すところは残す
        assert_eq!(err.outcome.zoom_misses.len(), 2);
        // 全員が 404 のときも失敗
        let z = FakeZoom::new(vec![(&l1, Ok((404, json!({}))))]);
        let err = find_and_link(&dead_hubspot(), &z, &[user("u1")], &[], today, &[])
            .await
            .err()
            .expect("失敗を返す");
        assert!(err.reason.contains("404 が 1 人"), "{}", err.reason);
        // 読もうとした人がいなければ失敗にしない
        let z = FakeZoom::new(vec![]);
        assert!(find_and_link(&dead_hubspot(), &z, &[], &[], today, &[])
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn hubspotが全部だめならrunは失敗を返す() {
        let l1 = list_path("u1");
        let z = FakeZoom::new(vec![
            (
                &l1,
                Ok((200, meetings(&[("m1", 8, "サンプル商事 初回MTG")]))),
            ),
            (
                "/past_meetings/m1/instances",
                Ok((200, instances(&[("uu1", "2026-01-19T01:00:00Z")]))),
            ),
        ]);
        let today = NaiveDate::from_ymd_opt(2026, 1, 20).unwrap();
        let err = find_and_link(&dead_hubspot(), &z, &[user("u1")], &[], today, &[])
            .await
            .err()
            .expect("失敗を返す");
        assert!(
            err.reason.contains("全部 HubSpot を読めませんでした"),
            "{}",
            err.reason
        );
        assert_eq!(
            (err.outcome.hubspot_tried, err.outcome.hubspot_failed),
            (1, 1)
        );
        assert_eq!(err.outcome.first, 1);
    }

    // ---- 2026-12-25 PR #740 の 4 回目のレビュー (名前は作り物)

    #[test]
    fn 既定の件名の語があっても会社名の決まりを通す() {
        let (last, first) = ("山田", "太郎");
        let other = deal("1", "株式会社テスト物流＿本社", "2026-01-08");
        // レビューの表の件名。どれも要約に出た別の会社 (テスト物流) には決まらない
        for (topic, company) in [
            ("サンプル急便様 初回Zoomミーティング", "サンプル急便"),
            (
                "株式会社サンプル急便 初回Zoomミーティング",
                "株式会社サンプル急便",
            ),
            ("【初回】サンプル急便様 Zoomミーティング", "サンプル急便"),
            ("【サンプル急便様】初回 Zoom Meeting", "サンプル急便"),
            ("サンプル急便様 初回Zoom打ち合わせ", "サンプル急便"),
        ] {
            assert_eq!(
                link_company(topic, last, first),
                TopicCompany::Name(company.into()),
                "{topic}"
            );
            let text = format!("{topic} テスト物流様の事例を紹介した");
            let (d, why) = choose_by_host(std::slice::from_ref(&other), "2026-01-19", &text, topic);
            assert!(d.is_none(), "{topic}: {why}");
        }
        // 担当者の名前と既定の語だけなら、会社名は無い (要約の文で探してよい)
        for topic in [
            "山田太郎さんのZoomミーティング",
            "山田 太郎 さんのZoomミーティング",
            "太郎 山田のZoomミーティング",
            "山田太郎のパーソナルミーティングルーム",
            "山田 太郎 の個人ミーティングルーム",
            "Zoomミーティング",
            "パーソナルミーティングルーム",
            "初回 山田太郎さんのZoom Meeting",
        ] {
            assert_eq!(
                link_company(topic, last, first),
                TopicCompany::None,
                "{topic}"
            );
        }
        // 会社名・ほかの人の名前が付けば、会社名がある側に倒す
        for topic in [
            "サンプル急便 個人ミーティングルーム",
            "サンプル急便様 Zoom Meeting",
            "ミーティング サンプル急便",
            "山田太郎さんのZoomミーティング サンプル急便",
            "鈴木様のZoomミーティング",
            "鈴木 一郎のパーソナルミーティングルーム",
        ] {
            assert_ne!(
                link_company(topic, last, first),
                TopicCompany::None,
                "{topic}"
            );
        }
        // 担当者の名前が分からなければ、名前が残るので会社名がある側に倒す
        assert_ne!(
            link_company("山田太郎さんのZoomミーティング", "", ""),
            TopicCompany::None
        );
    }

    #[tokio::test]
    async fn 開いた回や要約が全部読めない晩もrunは失敗を返す() {
        let l1 = list_path("u1");
        let today = NaiveDate::from_ymd_opt(2026, 1, 20).unwrap();
        // 一覧は読めるが、開いた回が全部読めない
        let z = FakeZoom::new(vec![
            (&l1, Ok((200, meetings(&[("m1", 8, "a"), ("m2", 8, "b")])))),
            ("/past_meetings/m1/instances", Err("http 429")),
            ("/past_meetings/m2/instances", Err("http 429")),
        ]);
        let err = find_and_link(&dead_hubspot(), &z, &[user("u1")], &[], today, &[])
            .await
            .err()
            .expect("失敗を返す");
        assert!(err.reason.contains("開いた回"), "{}", err.reason);
        assert!(err.reason.contains("429 が 2 回"), "{}", err.reason);
        assert_eq!(
            (
                err.outcome.instances_attempted,
                err.outcome.instances_failed
            ),
            (2, 2)
        );
        assert_eq!(err.outcome.zoom_misses.len(), 2);
        // 開いた回は読めるが、要約が全部読めない
        let z = FakeZoom::new(vec![
            (
                &l1,
                Ok((
                    200,
                    meetings(&[("m1", 8, "山田 太郎 さんのZoomミーティング")]),
                )),
            ),
            (
                "/past_meetings/m1/instances",
                Ok((200, instances(&[("uu1", "2026-01-19T01:00:00Z")]))),
            ),
            ("/meetings/uu1/meeting_summary", Err("http 401")),
        ]);
        let err = find_and_link(&dead_hubspot(), &z, &[user("u1")], &[], today, &[])
            .await
            .err()
            .expect("失敗を返す");
        assert!(err.reason.contains("要約"), "{}", err.reason);
        assert!(err.reason.contains("401 が 1 回"), "{}", err.reason);
        assert_eq!(
            (
                err.outcome.summaries_attempted,
                err.outcome.summaries_failed
            ),
            (1, 1)
        );
        // 一部だけ読めないなら失敗にしない (会議 0 件の静かな晩と同じく成功)
        let z = FakeZoom::new(vec![
            (&l1, Ok((200, meetings(&[("m1", 8, "a"), ("m2", 8, "b")])))),
            ("/past_meetings/m1/instances", Err("http 429")),
            ("/past_meetings/m2/instances", Ok((200, instances(&[])))),
        ]);
        let ok = find_and_link(&dead_hubspot(), &z, &[user("u1")], &[], today, &[])
            .await
            .expect("成功を返す");
        assert_eq!(
            (ok.out.instances_attempted, ok.out.instances_failed),
            (2, 1)
        );
    }
}
