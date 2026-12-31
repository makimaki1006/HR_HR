//! D151: 人が集めた Indeed の求人の一覧を、取引に付けて、商談の下調べ・MTG の準備・報告の下書きに出す。
//!
//! - 入れる口は、取引ごとの CSV のファイルか表の貼り付け (`POST /api/flow/indeed/{deal_id}/import`)。
//!   Indeed を機械で開く・読む道は作らない。HubSpot には書かない。
//! - 読める形は 4 つ。調べる人が出す `indeed_一覧_*.csv`・`indeed_公式_*.csv`・`indeed_検索ごと_*.csv` と、
//!   会社名・職種・勤務地・給与・URL のどれかを見出しにした表 (足りない列があっても入れられる)。
//!   拡張機能の元の CSV (見出しの名前が違う) は断る。
//! - 1 つの CSV に何社分も入っている。調べもの 1 つ (調べものの鍵) を 1 行にして、監査 DB の
//!   `flow_indeed_sets` に置く。HubSpot の会社の番号 (`company:hs:<番号>`) が付いた調べものは、その会社の
//!   取引に出る (成約の後の取引にも、同じ会社なら引き継がれる)。会社名だけの調べもの・職種×地域・公式の検索は
//!   付けずに「人が選ぶ一覧」に出し、人がこの取引に付ける (名前だけで付けると別の会社に付くことがあったため)。
//!   表の貼り付けは、入れた取引に付ける。
//! - 検索ごとの CSV だけにある「0 件の調べもの」は「調べたが 0 件」と出し、「まだ調べていない」と分ける。
//! - 同じ調べものを入れ直したら、求人の一覧は新しく集めた方に置き換える (付けた取引は残す)。
//! - スイッチ `FLOW_MEETING_PREP_INDEED` が `button` のときだけ動く。`off` (既定) なら口は断り、
//!   下調べなどは今までどおりの出し方のまま (監査 DB も読まない)。
//! - 単一インスタンス前提の部分は無い (付けるのは DB の条件付きの更新で 1 回だけ)。

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;
use crate::db::turso_http::ToSqlTurso;
use crate::flow::drafts::switch::Switch;

/// 動かすスイッチ。`button` で動く (人が入れたときだけ書く)。
pub static SWITCH: Switch = Switch::button("FLOW_MEETING_PREP_INDEED");

/// 送れる文の大きさ (仮。8 MiB)。調べる人の 1 日分の一覧は数百 KB の見込み。
pub const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
/// 1 回に読む行の上限 (仮)。
pub const MAX_ROWS: usize = 50_000;
/// 1 回に入れる調べものの上限 (仮)。超えたら断る (1 つの文で書くので、大きすぎる文にしない)。
pub const MAX_SETS: usize = 500;
/// 調べもの 1 つに持つ求人の上限 (仮)。超えた分は件数だけ数える。
pub const MAX_JOBS_PER_SET: usize = 500;
/// 1 つの欄に持つ文字の上限 (仮)。
const MAX_CELL_CHARS: usize = 300;
/// 人が選ぶ一覧に出す期間 (日、仮)。
pub const PENDING_DAYS: i64 = 90;
/// 人が選ぶ一覧に出す数。
pub const PENDING_LIMIT: usize = 100;

// ---------------------------------------------------------------------------
// 形
// ---------------------------------------------------------------------------

/// 求人がだれのものか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "FlowIndeedSide")]
pub enum IndeedSide {
    /// 相手の会社の求人 (調べた会社と同じ会社)
    Own,
    /// 競合の求人 (別の会社。職種×地域で調べた求人も)
    Rival,
    /// 同じ会社か確かめが要る
    Check,
}

/// 調べものの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "FlowIndeedKind")]
pub enum IndeedKind {
    /// 会社で調べた
    Company,
    /// 職種×地域で調べた
    Market,
    /// 公式の検索 (商談・MTG の前に調べた分)
    Official,
    /// 人が貼り付けた表・見出しの決まっていない CSV
    Table,
}

impl IndeedKind {
    fn as_str(self) -> &'static str {
        match self {
            IndeedKind::Company => "company",
            IndeedKind::Market => "market",
            IndeedKind::Official => "official",
            IndeedKind::Table => "table",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "company" => IndeedKind::Company,
            "market" => IndeedKind::Market,
            "official" => IndeedKind::Official,
            _ => IndeedKind::Table,
        }
    }

    /// 画面に出す名前
    pub fn label(self) -> &'static str {
        match self {
            IndeedKind::Company => "会社で調べた",
            IndeedKind::Market => "職種と地域で調べた",
            IndeedKind::Official => "公式の検索",
            IndeedKind::Table => "貼り付けた表",
        }
    }
}

/// 求人 1 件。名前・勤務地・給与・URL だけを持つ。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(rename = "FlowIndeedJob")]
pub struct IndeedJob {
    pub side: Option<IndeedSide>,
    pub title: String,
    pub company: String,
    pub location: String,
    pub salary: String,
    pub employment: String,
    /// `https://` で始まるものだけ
    pub url: String,
    /// 公開日 (または掲載からの日数)
    pub posted: String,
    /// 集めた日時 (日本時間 `YYYY-MM-DD HH:MM`)
    pub collected_at: String,
}

/// 読み取った調べもの 1 つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSet {
    /// 調べものの鍵。表は空 (入れるときに決める)
    pub key: String,
    /// もとの鍵 (公式の検索を 1 つのファイルの中で分けたときも、分ける前の鍵)
    pub base: String,
    pub kind: IndeedKind,
    /// 何で調べたか (検索の言葉・場所など)
    pub label: String,
    /// 調べた会社の名前
    pub company_name: String,
    /// HubSpot の会社の番号 (`hs:<番号>`)。分からなければ `None`
    pub company_key: Option<String>,
    /// 求人の一覧。検索ごとの CSV だけなら `None` (一覧はまだ)
    pub jobs: Option<Vec<IndeedJob>>,
    /// 上限を超えて持たなかった求人の数
    pub jobs_cut: usize,
    pub items_at: String,
    /// 検索ごとの CSV の求人の件数 (重なりを除く) の合計。無ければ `None`
    pub searched: Option<i64>,
    /// 検索が全部終わったか
    pub search_done: Option<bool>,
    pub searched_at: String,
}

/// ファイルの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "FlowIndeedFileKind")]
pub enum IndeedFileKind {
    Listing,
    Official,
    Searches,
    Table,
}

impl IndeedFileKind {
    pub fn label(self) -> &'static str {
        match self {
            IndeedFileKind::Listing => "Indeed の一覧",
            IndeedFileKind::Official => "公式の検索の一覧",
            IndeedFileKind::Searches => "検索ごとの件数",
            IndeedFileKind::Table => "表",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub file_kind: IndeedFileKind,
    pub sets: Vec<ParsedSet>,
    /// 読んだ行
    pub rows: usize,
    /// 中身が無く飛ばした行
    pub skipped: usize,
}

/// 読めなかった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndeedParseError {
    Empty,
    /// 拡張機能の元の CSV
    Raw,
    NoColumns,
    TooBig,
    TooManyRows,
    TooManySets,
    Unreadable,
}

impl IndeedParseError {
    pub fn message(&self) -> String {
        match self {
            IndeedParseError::Empty => "中身がありません。見出しの行と求人の行を入れてください".into(),
            IndeedParseError::Raw => "拡張機能が出した元の CSV は、そのままでは入れられません。調べる人が出す「indeed_一覧」の CSV を入れてください".into(),
            IndeedParseError::NoColumns => "見出しの行を読めません。会社名・職種・勤務地・給与・URL のどれかを見出しに入れてください".into(),
            IndeedParseError::TooBig => format!("大きすぎます（{} MB まで）。日付ごとのファイルに分けて入れてください", MAX_TEXT_BYTES / 1024 / 1024),
            IndeedParseError::TooManyRows => format!("行が多すぎます（{MAX_ROWS} 行まで）。日付ごとのファイルに分けて入れてください"),
            IndeedParseError::TooManySets => format!("調べものが多すぎます（1 回に {MAX_SETS} 件まで）。ファイルを分けて入れてください"),
            IndeedParseError::Unreadable => "表の形を読めませんでした。CSV か、タブで区切った表を入れてください".into(),
        }
    }
}

// ---------------------------------------------------------------------------
// 読み取り
// ---------------------------------------------------------------------------

/// 欄の文字を整える (前後の空白、表計算ソフトの式を止める頭の `'`、長すぎる分)。
fn clean(raw: &str) -> String {
    let t = raw.trim();
    let t = match t.strip_prefix('\'') {
        Some(rest) if rest.starts_with(['=', '+', '-', '@']) => rest,
        _ => t,
    };
    t.chars()
        .take(MAX_CELL_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

fn safe_url(raw: &str) -> String {
    let u = clean(raw);
    if u.starts_with("https://") && !u.chars().any(char::is_whitespace) {
        u
    } else {
        String::new()
    }
}

/// 集めた日時を日本時間の `YYYY-MM-DD HH:MM` にする。`utc` は UTC で書かれた欄 (公式の CSV)。
/// 読めなければ元の文字 (長さだけ切る) を返す。
pub fn collected_jst(raw: &str, utc: bool) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    let naive = chrono::DateTime::parse_from_rfc3339(t)
        .map(|d| d.with_timezone(&chrono::Utc).naive_utc())
        .ok()
        .map(|n| (n, true))
        .or_else(|| {
            [
                "%Y-%m-%d %H:%M:%S",
                "%Y-%m-%d %H:%M",
                "%Y/%m/%d %H:%M:%S",
                "%Y/%m/%d %H:%M",
            ]
            .iter()
            .find_map(|f| chrono::NaiveDateTime::parse_from_str(t, f).ok())
            .map(|n| (n, utc))
        });
    match naive {
        Some((n, is_utc)) => {
            let jst = if is_utc {
                n + chrono::Duration::hours(9)
            } else {
                n
            };
            jst.format("%Y-%m-%d %H:%M").to_string()
        }
        None => t.chars().take(32).collect(),
    }
}

struct Header {
    names: Vec<String>,
}

impl Header {
    fn idx(&self, aliases: &[&str]) -> Option<usize> {
        aliases
            .iter()
            .find_map(|a| self.names.iter().position(|n| n == a))
    }
    fn has(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }
}

fn cell(rec: &csv::StringRecord, i: Option<usize>) -> String {
    i.and_then(|i| rec.get(i)).map(clean).unwrap_or_default()
}

/// 入れられた文を読む。`deal_company` は表の貼り付けで「相手の会社の求人」を見分ける会社名 (取引の会社)。
pub fn parse(text: &str, deal_company: &[String]) -> Result<Parsed, IndeedParseError> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(IndeedParseError::TooBig);
    }
    let text = text.trim_start_matches('\u{feff}');
    let Some(first) = text.lines().find(|l| !l.trim().is_empty()) else {
        return Err(IndeedParseError::Empty);
    };
    let delimiter = if first.matches('\t').count() > first.matches(',').count() {
        b'\t'
    } else {
        b','
    };
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(true)
        .from_reader(text.trim_start().as_bytes());
    let header = Header {
        names: reader
            .headers()
            .map_err(|_| IndeedParseError::Unreadable)?
            .iter()
            .map(|h| h.trim().trim_start_matches('\u{feff}').to_string())
            .collect(),
    };
    if header
        .names
        .iter()
        .any(|h| h.starts_with("indeed_") || h.contains("jcs-") || h.contains("css-"))
    {
        return Err(IndeedParseError::Raw);
    }
    let mut records = Vec::new();
    for r in reader.records() {
        let r = r.map_err(|_| IndeedParseError::Unreadable)?;
        records.push(r);
        if records.len() > MAX_ROWS {
            return Err(IndeedParseError::TooManyRows);
        }
    }
    let parsed = if header.has("調べものの鍵") && header.has("求人の件数（重なりを除く）")
    {
        parse_searches(&header, &records)
    } else if header.has("調べものの鍵") && header.has("求人名") {
        parse_listing(&header, &records)
    } else if header.has("商談・MTGの日") && header.has("求人名") {
        parse_official(&header, &records)
    } else {
        parse_table(&header, &records, deal_company)?
    };
    if parsed.sets.len() > MAX_SETS {
        return Err(IndeedParseError::TooManySets);
    }
    Ok(parsed)
}

fn side_of_match(raw: &str) -> Option<IndeedSide> {
    match raw.trim() {
        "同じ会社" => Some(IndeedSide::Own),
        "別の会社" => Some(IndeedSide::Rival),
        "要確認" => Some(IndeedSide::Check),
        _ => None,
    }
}

/// `company:hs:<数字>` だけを会社の番号にする。名前だけの鍵は付けない。
fn company_key_of(key: &str) -> Option<String> {
    let id = key.strip_prefix("company:hs:")?;
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then(|| format!("hs:{id}"))
}

/// 同じ求人 (求人番号、無ければ URL、無ければ名前・会社・勤務地) は、新しく集めた方を残す。
fn push_job(
    jobs: &mut BTreeMap<String, (usize, IndeedJob)>,
    order: &mut usize,
    id: &str,
    job: IndeedJob,
) {
    let key = if !id.is_empty() {
        format!("id:{id}")
    } else if !job.url.is_empty() {
        format!("url:{}", job.url)
    } else {
        format!("t:{}|{}|{}", job.title, job.company, job.location)
    };
    *order += 1;
    match jobs.get_mut(&key) {
        Some((_, old)) if old.collected_at > job.collected_at => {}
        Some(slot) => slot.1 = job,
        None => {
            jobs.insert(key, (*order, job));
        }
    }
}

struct Acc {
    set: ParsedSet,
    jobs: BTreeMap<String, (usize, IndeedJob)>,
    order: usize,
}

fn finish(acc: Vec<Acc>) -> Vec<ParsedSet> {
    acc.into_iter()
        .map(|mut a| {
            let mut jobs: Vec<(usize, IndeedJob)> = a.jobs.into_values().collect();
            jobs.sort_by_key(|(o, _)| *o);
            let total = jobs.len();
            let jobs: Vec<IndeedJob> = jobs
                .into_iter()
                .take(MAX_JOBS_PER_SET)
                .map(|(_, j)| j)
                .collect();
            a.set.jobs_cut = total - jobs.len();
            a.set.items_at = jobs
                .iter()
                .map(|j| j.collected_at.clone())
                .max()
                .unwrap_or_default();
            a.set.jobs = Some(jobs);
            a.set
        })
        .collect()
}

fn acc_for<'a>(acc: &'a mut Vec<Acc>, key: &str, make: impl FnOnce() -> ParsedSet) -> &'a mut Acc {
    if let Some(i) = acc.iter().position(|a| a.set.key == key) {
        return &mut acc[i];
    }
    acc.push(Acc {
        set: make(),
        jobs: BTreeMap::new(),
        order: 0,
    });
    acc.last_mut().expect("今足した")
}

fn empty_set(key: &str, kind: IndeedKind) -> ParsedSet {
    ParsedSet {
        key: key.into(),
        base: key.into(),
        kind,
        label: String::new(),
        company_name: String::new(),
        company_key: None,
        jobs: None,
        jobs_cut: 0,
        items_at: String::new(),
        searched: None,
        search_done: None,
        searched_at: String::new(),
    }
}

fn kind_of(raw: &str, key: &str) -> IndeedKind {
    if raw == "会社" || key.starts_with("company:") {
        IndeedKind::Company
    } else {
        IndeedKind::Market
    }
}

fn label_of(kind: IndeedKind, company: &str, q: &str, l: &str) -> String {
    let search = [q, l]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("・");
    match kind {
        IndeedKind::Company if !company.is_empty() => company.to_string(),
        _ => search,
    }
}

fn parse_listing(h: &Header, records: &[csv::StringRecord]) -> Parsed {
    let c = |n: &str| h.idx(&[n]);
    let (at, kind_i, company_i, q_i, l_i, match_i) = (
        c("取得日時"),
        c("調べものの種類"),
        c("調べた会社"),
        c("検索の言葉"),
        c("検索の場所"),
        c("調べた会社との一致"),
    );
    let (title_i, name_i, loc_i, sal_i, emp_i, posted_i, days_i, id_i, url_i, key_i) = (
        c("求人名"),
        c("会社名"),
        c("勤務地"),
        c("給与の表記"),
        c("雇用形態"),
        c("公開日"),
        c("掲載からの日数"),
        c("求人番号"),
        c("求人のURL"),
        c("調べものの鍵"),
    );
    let mut acc: Vec<Acc> = Vec::new();
    let (mut rows, mut skipped) = (0, 0);
    for r in records {
        let key = cell(r, key_i);
        let title = cell(r, title_i);
        if key.is_empty() || title.is_empty() {
            skipped += 1;
            continue;
        }
        rows += 1;
        let kind = kind_of(&cell(r, kind_i), &key);
        let company = cell(r, company_i);
        let a = acc_for(&mut acc, &key, || {
            let mut s = empty_set(&key, kind);
            s.company_name = company.clone();
            s.company_key = company_key_of(&key);
            s.label = label_of(kind, &company, &cell(r, q_i), &cell(r, l_i));
            s
        });
        let side = side_of_match(&cell(r, match_i)).or(match kind {
            IndeedKind::Company => Some(IndeedSide::Check),
            _ => Some(IndeedSide::Rival),
        });
        let posted = Some(cell(r, posted_i))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cell(r, days_i));
        let job = IndeedJob {
            side,
            title,
            company: cell(r, name_i),
            location: cell(r, loc_i),
            salary: cell(r, sal_i),
            employment: cell(r, emp_i),
            url: safe_url(&cell(r, url_i)),
            posted,
            collected_at: collected_jst(&cell(r, at), false),
        };
        let id = cell(r, id_i);
        let mut order = a.order;
        push_job(&mut a.jobs, &mut order, &id, job);
        a.order = order;
    }
    Parsed {
        file_kind: IndeedFileKind::Listing,
        sets: finish(acc),
        rows,
        skipped,
    }
}

fn parse_official(h: &Header, records: &[csv::StringRecord]) -> Parsed {
    let c = |n: &str| h.idx(&[n]);
    let (day_i, purpose_i, q_i, l_i, match_i) = (
        c("商談・MTGの日"),
        c("目的"),
        c("検索の言葉"),
        c("検索の場所"),
        c("調べた会社との一致"),
    );
    let (title_i, name_i, loc_i, sal_i, emp_i, posted_i, url_i, at_i) = (
        c("求人名"),
        c("会社名"),
        c("勤務地"),
        c("給与（詳細の本文から）"),
        c("雇用形態"),
        c("公開日"),
        c("求人のURL"),
        c("取得日時UTC"),
    );
    let rank_i = c("順位");
    let mut acc: Vec<Acc> = Vec::new();
    // 日・目的・言葉・場所 → (何回目の検索か, 前の行の順位)。順位が前の行より大きくならなければ、
    // 次の検索 (同じ条件で調べた別の会社など) が始まったとみなして別の調べものにする
    let mut runs: HashMap<String, (u32, Option<u32>)> = HashMap::new();
    let (mut rows, mut skipped) = (0, 0);
    for r in records {
        let title = cell(r, title_i);
        if title.is_empty() {
            skipped += 1;
            continue;
        }
        rows += 1;
        let (day, purpose, q, l) = (
            cell(r, day_i),
            cell(r, purpose_i),
            cell(r, q_i),
            cell(r, l_i),
        );
        let base = format!("official:{day}|{purpose}|{q}|{l}");
        let rank = cell(r, rank_i).parse::<u32>().ok();
        let run = runs.entry(base.clone()).or_insert((1, None));
        if let (Some(now), Some(before)) = (rank, run.1) {
            if now <= before {
                run.0 += 1;
            }
        }
        if rank.is_some() {
            run.1 = rank;
        }
        let key = if run.0 == 1 {
            base.clone()
        } else {
            format!("{base}#run{}", run.0)
        };
        let a = acc_for(&mut acc, &key, || {
            let mut s = empty_set(&key, IndeedKind::Official);
            s.base = base.clone();
            let search = label_of(IndeedKind::Official, "", &q, &l);
            s.label = [day.as_str(), purpose.as_str(), search.as_str()]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" ");
            s
        });
        let job = IndeedJob {
            side: side_of_match(&cell(r, match_i)).or(Some(IndeedSide::Check)),
            title,
            company: cell(r, name_i),
            location: cell(r, loc_i),
            salary: cell(r, sal_i),
            employment: cell(r, emp_i),
            url: safe_url(&cell(r, url_i)),
            posted: cell(r, posted_i),
            collected_at: collected_jst(&cell(r, at_i), true),
        };
        let mut order = a.order;
        push_job(&mut a.jobs, &mut order, "", job);
        a.order = order;
    }
    Parsed {
        file_kind: IndeedFileKind::Official,
        sets: finish(acc),
        rows,
        skipped,
    }
}

fn parse_searches(h: &Header, records: &[csv::StringRecord]) -> Parsed {
    let c = |n: &str| h.idx(&[n]);
    let (at_i, kind_i, company_i, q_i, l_i, count_i, done_i, key_i) = (
        c("時刻"),
        c("調べものの種類"),
        c("調べた会社"),
        c("検索の言葉"),
        c("検索の場所"),
        c("求人の件数（重なりを除く）"),
        c("この検索は終わったか"),
        c("調べものの鍵"),
    );
    // 鍵 → (検索の言葉, 場所) → 最後の行 (時刻, 件数, 終わったか)。ファイルは回ごとに書き足されるので、検索ごとに最後の行を使う
    let mut by_key: Vec<(ParsedSet, BTreeMap<(String, String), (String, i64, bool)>)> = Vec::new();
    let (mut rows, mut skipped) = (0, 0);
    for r in records {
        let key = cell(r, key_i);
        let Ok(count) = cell(r, count_i).parse::<i64>() else {
            skipped += 1;
            continue;
        };
        if key.is_empty() || count < 0 {
            skipped += 1;
            continue;
        }
        rows += 1;
        let kind = kind_of(&cell(r, kind_i), &key);
        let company = cell(r, company_i);
        let (q, l) = (cell(r, q_i), cell(r, l_i));
        let i = match by_key.iter().position(|(s, _)| s.key == key) {
            Some(i) => i,
            None => {
                let mut s = empty_set(&key, kind);
                s.company_name = company.clone();
                s.company_key = company_key_of(&key);
                s.label = label_of(kind, &company, &q, &l);
                by_key.push((s, BTreeMap::new()));
                by_key.len() - 1
            }
        };
        let at = collected_jst(&cell(r, at_i), false);
        let done = cell(r, done_i).starts_with("終わった");
        let slot = by_key[i]
            .1
            .entry((q, l))
            .or_insert((String::new(), 0, false));
        if at >= slot.0 {
            *slot = (at, count, done);
        }
    }
    let sets = by_key
        .into_iter()
        .map(|(mut s, searches)| {
            s.searched = Some(searches.values().map(|v| v.1).sum());
            s.search_done = Some(searches.values().all(|v| v.2));
            s.searched_at = searches
                .values()
                .map(|v| v.0.clone())
                .max()
                .unwrap_or_default();
            s
        })
        .collect();
    Parsed {
        file_kind: IndeedFileKind::Searches,
        sets,
        rows,
        skipped,
    }
}

const TABLE_COMPANY: &[&str] = &["会社名", "会社", "企業名", "事業所名", "店舗名"];
const TABLE_TITLE: &[&str] = &["職種", "求人名", "求人タイトル", "仕事", "仕事内容"];
const TABLE_LOCATION: &[&str] = &["勤務地", "勤務先", "場所", "所在地"];
const TABLE_SALARY: &[&str] = &["給与", "給与の表記", "給料", "月給", "時給"];
const TABLE_URL: &[&str] = &["URL", "url", "求人のURL", "リンク", "求人URL"];
const TABLE_SIDE: &[&str] = &["区分", "自社か競合か", "調べた会社との一致"];
const TABLE_EMPLOYMENT: &[&str] = &["雇用形態"];
const TABLE_POSTED: &[&str] = &["公開日", "掲載日"];

fn table_side(raw: &str) -> Option<IndeedSide> {
    if raw.is_empty() {
        return None;
    }
    side_of_match(raw).or(
        if ["自社", "相手", "同じ"].iter().any(|w| raw.contains(w)) {
            Some(IndeedSide::Own)
        } else if ["競合", "他社", "別"].iter().any(|w| raw.contains(w)) {
            Some(IndeedSide::Rival)
        } else {
            Some(IndeedSide::Check)
        },
    )
}

fn parse_table(
    h: &Header,
    records: &[csv::StringRecord],
    deal_company: &[String],
) -> Result<Parsed, IndeedParseError> {
    let (company_i, title_i, loc_i, sal_i, url_i) = (
        h.idx(TABLE_COMPANY),
        h.idx(TABLE_TITLE),
        h.idx(TABLE_LOCATION),
        h.idx(TABLE_SALARY),
        h.idx(TABLE_URL),
    );
    if [company_i, title_i, loc_i, sal_i, url_i]
        .iter()
        .all(Option::is_none)
    {
        return Err(IndeedParseError::NoColumns);
    }
    let (side_i, emp_i, posted_i) = (
        h.idx(TABLE_SIDE),
        h.idx(TABLE_EMPLOYMENT),
        h.idx(TABLE_POSTED),
    );
    let ours: Vec<String> = deal_company
        .iter()
        .map(|n| crate::flow::list_intake::normalize_company_name(n))
        .filter(|n| !n.is_empty())
        .collect();
    let mut jobs = BTreeMap::new();
    let mut order = 0;
    let (mut rows, mut skipped) = (0, 0);
    for r in records {
        let job = IndeedJob {
            side: None,
            title: cell(r, title_i),
            company: cell(r, company_i),
            location: cell(r, loc_i),
            salary: cell(r, sal_i),
            employment: cell(r, emp_i),
            url: safe_url(&cell(r, url_i)),
            posted: cell(r, posted_i),
            collected_at: String::new(),
        };
        if [
            &job.title,
            &job.company,
            &job.location,
            &job.salary,
            &job.url,
        ]
        .iter()
        .all(|s| s.is_empty())
        {
            skipped += 1;
            continue;
        }
        rows += 1;
        let side = table_side(&cell(r, side_i)).or_else(|| {
            if job.company.is_empty() {
                Some(IndeedSide::Check)
            } else if ours.contains(&crate::flow::list_intake::normalize_company_name(
                &job.company,
            )) {
                Some(IndeedSide::Own)
            } else {
                Some(IndeedSide::Rival)
            }
        });
        push_job(&mut jobs, &mut order, "", IndeedJob { side, ..job });
    }
    if rows == 0 {
        return Err(IndeedParseError::Empty);
    }
    let mut set = empty_set("", IndeedKind::Table);
    set.label = IndeedKind::Table.label().into();
    Ok(Parsed {
        file_kind: IndeedFileKind::Table,
        sets: finish(vec![Acc { set, jobs, order }]),
        rows,
        skipped,
    })
}

// ---------------------------------------------------------------------------
// 置き場所 (監査 DB の flow_indeed_sets と、取引から外した印の flow_indeed_hidden)
// ---------------------------------------------------------------------------

/// 置いた調べもの 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "FlowIndeedSet")]
pub struct IndeedSet {
    pub key: String,
    /// もとの調べものの鍵 (会社の番号の無い調べものは、中身ごとに別の 1 行にするので、`key` と違う)
    pub base_key: String,
    pub kind: IndeedKind,
    pub label: String,
    pub company_name: String,
    pub company_key: Option<String>,
    /// 人が付けた取引 (会社の番号の無い調べもの)・入れた取引 (貼り付けた表)。会社の番号で出るものは空
    pub deal_id: Option<String>,
    /// 求人の一覧 (まだ入っていなければ空で `has_jobs` が false)
    pub jobs: Vec<IndeedJob>,
    pub has_jobs: bool,
    pub items_at: String,
    #[ts(type = "number | null")]
    pub searched: Option<i64>,
    pub search_done: Option<bool>,
    pub searched_at: String,
    pub imported_by: String,
    pub imported_at: String,
    pub file_name: String,
    pub assigned_by: String,
    pub assigned_at: String,
    /// 同じもとの鍵 (同じ名前など) の調べものが付いている取引 (人が選ぶ一覧だけ。別の会社のことがある)
    pub same_base_deals: Vec<String>,
}

impl IndeedSet {
    pub fn count(&self, side: IndeedSide) -> usize {
        self.jobs.iter().filter(|j| j.side == Some(side)).count()
    }

    /// 調べたが 0 件 (検索ごとの件数が 0、または一覧が空で入っている)
    pub fn is_zero(&self) -> bool {
        if self.has_jobs {
            self.jobs.is_empty()
        } else {
            self.searched == Some(0)
        }
    }

    /// 一覧を入れた後に調べ直して 0 件だった (一覧より新しい検索の件数が 0)
    pub fn rechecked_zero(&self) -> bool {
        self.has_jobs
            && !self.jobs.is_empty()
            && self.searched == Some(0)
            && self.searched_at > self.items_at
    }

    /// 集めた日時 (一覧、無ければ検索)
    pub fn collected_at(&self) -> &str {
        if self.items_at.is_empty() {
            &self.searched_at
        } else {
            &self.items_at
        }
    }
}

const COLUMNS: &str = "set_key, base_key, kind, label, company_name, company_key, deal_id, items, items_at, \
     searched, search_done, searched_at, imported_by, imported_at, file_name, assigned_by, assigned_at";

fn row(r: &HashMap<String, Value>) -> IndeedSet {
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let opt = |k: &str| r.get(k).and_then(Value::as_str).map(String::from);
    let int = |k: &str| r.get(k).and_then(Value::as_i64);
    let items = opt("items");
    let jobs: Vec<IndeedJob> = items
        .as_deref()
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or_default();
    IndeedSet {
        key: s("set_key"),
        base_key: s("base_key"),
        kind: IndeedKind::from_str(&s("kind")),
        label: s("label"),
        company_name: s("company_name"),
        company_key: opt("company_key"),
        deal_id: opt("deal_id"),
        has_jobs: items.is_some(),
        jobs,
        items_at: s("items_at"),
        searched: int("searched"),
        search_done: int("search_done").map(|v| v != 0),
        searched_at: s("searched_at"),
        imported_by: s("imported_by"),
        imported_at: s("imported_at"),
        file_name: s("file_name"),
        assigned_by: s("assigned_by"),
        assigned_at: s("assigned_at"),
        same_base_deals: Vec::new(),
    }
}

/// 入れた結果の数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "FlowIndeedImportResponse")]
pub struct IndeedImportResponse {
    pub file_kind: String,
    /// 読んだ行
    pub rows: u32,
    /// 中身が無く飛ばした行
    pub skipped: u32,
    /// 調べものの数
    pub sets: u32,
    /// この取引に出る (取引の会社の番号が付いたもの・貼り付けた表)
    pub attached: u32,
    /// 別の会社の番号が付いていて、その会社の取引に出る
    pub other_company: u32,
    /// 会社が決められず、人が選ぶ一覧に入った
    pub pending: u32,
    /// 会社の番号が無く、前と同じ中身がもう入っていたもの (書き直していない)
    pub unchanged: u32,
    /// 上限を超えて持たなかった求人
    pub jobs_cut: u32,
}

/// 入れる人。
#[derive(Debug, Clone, Default)]
pub struct Importer {
    pub email: String,
    pub account_id: String,
    pub session_id: String,
}

/// 会社の番号の無い調べものの、中身の印 (同じ中身なら同じ行にし、違えば別の行にする)。
fn fingerprint(s: &ParsedSet, items: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    let text = serde_json::json!([
        s.kind.as_str(),
        s.label,
        s.company_name,
        items,
        s.items_at,
        s.searched,
        s.search_done,
        s.searched_at,
    ])
    .to_string();
    Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 跡に残す鍵。会社名・検索の言葉が入る鍵は、名前の部分を伏せる。
fn log_key(key: &str) -> String {
    if key.starts_with("company:hs:") || key.starts_with("table:") {
        return key.to_string();
    }
    use sha2::{Digest, Sha256};
    let prefix = key.split(':').next().unwrap_or("");
    let hash: String = Sha256::digest(key.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{prefix}:(伏せた):{hash}")
}

/// 入れられなかった理由。まとめて 1 回で書くので、途中までにはならない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(pub String);

impl StoreError {
    /// 監査 DB が文を断った (書いていないと分かる)。それ以外 (送れなかった・返事が無い・読めない) は、
    /// 書けたかどうか分からない
    pub fn surely_not_written(&self) -> bool {
        self.0.starts_with("Turso SQL error:")
    }
}

/// 読んだ調べものを置く。`deal_company_ids` は取引の会社の番号 (HubSpot)。
///
/// - 会社の番号が付いたもの → 取引には付けず、会社の番号で出す (取引の会社を直せば出なくなる)。
///   入れ直したら一覧・件数は新しく集めた方を使う
/// - 会社の番号が無いもの (会社名だけ・職種×地域・公式) → 中身ごとに別の 1 行にして人が選ぶ一覧へ。
///   名前が同じでも、もう付いている行は書き換えない。前と同じ中身なら書き直さない
/// - 貼り付けた表 → 入れた取引に付ける
/// - 全部の調べものを 1 つの文で書く (全部入るか、何も入らないか)
pub async fn store(
    audit: &AuditDb,
    parsed: Parsed,
    deal_id: &str,
    deal_company_ids: &[String],
    file_name: &str,
    who: &Importer,
) -> Result<IndeedImportResponse, StoreError> {
    let mut res = IndeedImportResponse {
        file_kind: parsed.file_kind.label().into(),
        rows: parsed.rows as u32,
        skipped: parsed.skipped as u32,
        sets: parsed.sets.len() as u32,
        ..Default::default()
    };
    let now = crate::audit::now_iso8601();
    let file_name: String = clean(file_name).chars().take(120).collect();
    // (行の値, 会社の番号の無い調べものか)
    let mut prepared: Vec<(Value, bool)> = Vec::new();
    for s in parsed.sets {
        res.jobs_cut += s.jobs_cut as u32;
        let items = s
            .jobs
            .as_ref()
            .map(|j| serde_json::to_string(j).unwrap_or_else(|_| "[]".into()));
        let (key, deal, keyless) = match (&s.company_key, s.kind) {
            (_, IndeedKind::Table) => {
                res.attached += 1;
                let key = format!("table:{deal_id}:{}", crate::audit::new_uuid());
                (key, Some(deal_id.to_string()), false)
            }
            (Some(k), _) => {
                if deal_company_ids.iter().any(|c| format!("hs:{c}") == *k) {
                    res.attached += 1;
                } else {
                    res.other_company += 1;
                }
                (s.key.clone(), None, false)
            }
            (None, _) => (
                format!("{}#{}", s.key, fingerprint(&s, items.as_deref())),
                None,
                true,
            ),
        };
        let base = if s.kind == IndeedKind::Table {
            key.clone()
        } else {
            s.base.clone()
        };
        prepared.push((
            serde_json::json!({
                "k": key, "b": base, "kind": s.kind.as_str(), "label": s.label,
                "cn": s.company_name, "ck": s.company_key, "d": deal, "items": items,
                "ia": s.items_at, "s": s.searched, "sd": s.search_done.map(i64::from),
                "sa": s.searched_at,
            }),
            keyless,
        ));
    }
    let who = who.clone();
    let a = audit.clone();
    let deal = deal_id.to_string();
    let res = blocking(audit, move |t| {
        // 会社の番号の無い調べもので、同じ中身がもう入っているものは書かない (付いた取引も中身もそのまま)
        let keyless: Vec<String> = prepared
            .iter()
            .filter(|(_, k)| *k)
            .filter_map(|(v, _)| v["k"].as_str().map(String::from))
            .collect();
        let mut known = std::collections::HashSet::new();
        for chunk in keyless.chunks(400) {
            let marks: Vec<String> = (1..=chunk.len()).map(|i| format!("?{i}")).collect();
            let params: Vec<&dyn ToSqlTurso> =
                chunk.iter().map(|k| k as &dyn ToSqlTurso).collect();
            for r in t.query(
                &format!(
                    "SELECT set_key FROM flow_indeed_sets WHERE set_key IN ({})",
                    marks.join(", ")
                ),
                &params,
            )? {
                if let Some(k) = r.get("set_key").and_then(Value::as_str) {
                    known.insert(k.to_string());
                }
            }
        }
        let mut res = res;
        let mut rows = Vec::new();
        for (v, keyless) in prepared {
            if keyless {
                if known.contains(v["k"].as_str().unwrap_or("")) {
                    res.unchanged += 1;
                    continue;
                }
                res.pending += 1;
            }
            rows.push(v);
        }
        if !rows.is_empty() {
            let payload = Value::Array(rows).to_string();
            // 1 つの文で全部を書く。会社の番号の無い調べものは鍵が中身ごとに違うので、ここで書き換わるのは
            // 会社の番号の付いた調べもの (一覧と検索ごとの件数をまとめる) だけ
            t.execute(
                &format!(
                    "INSERT INTO flow_indeed_sets ({COLUMNS}) \
                     SELECT json_extract(value, '$.k'), json_extract(value, '$.b'), json_extract(value, '$.kind'), \
                     json_extract(value, '$.label'), json_extract(value, '$.cn'), json_extract(value, '$.ck'), \
                     json_extract(value, '$.d'), json_extract(value, '$.items'), json_extract(value, '$.ia'), \
                     json_extract(value, '$.s'), json_extract(value, '$.sd'), json_extract(value, '$.sa'), \
                     ?2, ?3, ?4, '', '' FROM json_each(?1) WHERE true \
                     ON CONFLICT(set_key) DO UPDATE SET kind = excluded.kind, label = excluded.label, \
                     company_name = CASE WHEN excluded.company_name <> '' THEN excluded.company_name ELSE flow_indeed_sets.company_name END, \
                     items = CASE WHEN excluded.items IS NOT NULL AND excluded.items_at >= flow_indeed_sets.items_at THEN excluded.items ELSE flow_indeed_sets.items END, \
                     items_at = CASE WHEN excluded.items IS NOT NULL AND excluded.items_at >= flow_indeed_sets.items_at THEN excluded.items_at ELSE flow_indeed_sets.items_at END, \
                     searched = CASE WHEN excluded.searched IS NOT NULL AND excluded.searched_at >= flow_indeed_sets.searched_at THEN excluded.searched ELSE flow_indeed_sets.searched END, \
                     search_done = CASE WHEN excluded.searched IS NOT NULL AND excluded.searched_at >= flow_indeed_sets.searched_at THEN excluded.search_done ELSE flow_indeed_sets.search_done END, \
                     searched_at = CASE WHEN excluded.searched IS NOT NULL AND excluded.searched_at >= flow_indeed_sets.searched_at THEN excluded.searched_at ELSE flow_indeed_sets.searched_at END, \
                     imported_by = excluded.imported_by, imported_at = excluded.imported_at, file_name = excluded.file_name"
                ),
                &[&payload, &who.email, &now, &file_name],
            )?;
        }
        // だれがいつ入れたかの跡 (件数だけ。残せなくても入れた分は戻さない)
        let meta = serde_json::json!({
            "file_kind": res.file_kind, "rows": res.rows, "sets": res.sets,
            "attached": res.attached, "other_company": res.other_company,
            "pending": res.pending, "unchanged": res.unchanged,
        })
        .to_string();
        if !crate::audit::dao::insert_activity(&a, &who.account_id, &who.session_id, "flow_indeed_import", "deal", &deal, &meta) {
            tracing::warn!("flow: Indeed の一覧を入れた跡を残せませんでした");
        }
        Ok(res)
    })
    .await
    .map_err(StoreError)?;
    Ok(res)
}

/// 取引に出す調べものの条件 (この取引に付いたもの・取引の会社の番号が付いたもの)。
/// 職種×地域の調べものは、取引に付けても人が選ぶ一覧に残し、ほかの取引にも付けられる。付いた取引は
/// `flow_indeed_links` に持つ (1 つの取引に 1 行)。
fn deal_filter(deal_mark: &str, companies: &[String], first: usize) -> String {
    let linked =
        format!("set_key IN (SELECT set_key FROM flow_indeed_links WHERE deal_id = {deal_mark})");
    if companies.is_empty() {
        return format!("(deal_id = {deal_mark} OR {linked})");
    }
    let marks: Vec<String> = (first..first + companies.len())
        .map(|i| format!("?{i}"))
        .collect();
    format!(
        "(deal_id = {deal_mark} OR {linked} OR company_key IN ({}))",
        marks.join(", ")
    )
}

/// 取引の画面に出す調べもの: (出すもの, この取引から外したもの)。新しく入れた順。
pub async fn for_deal_with_hidden(
    audit: &AuditDb,
    deal_id: &str,
    company_ids: &[String],
) -> Result<(Vec<IndeedSet>, Vec<IndeedSet>), String> {
    let deal = deal_id.to_string();
    let keys: Vec<String> = company_ids.iter().map(|c| format!("hs:{c}")).collect();
    blocking(audit, move |t| {
        let sql = format!(
            "SELECT {COLUMNS}, (SELECT 1 FROM flow_indeed_hidden h WHERE h.deal_id = ?1 AND h.set_key = flow_indeed_sets.set_key) AS hidden \
             FROM flow_indeed_sets WHERE {} ORDER BY imported_at DESC, set_key",
            deal_filter("?1", &keys, 2)
        );
        let mut params: Vec<&dyn ToSqlTurso> = vec![&deal];
        params.extend(keys.iter().map(|k| k as &dyn ToSqlTurso));
        let rows = t.query(&sql, &params)?;
        let (mut shown, mut hidden) = (Vec::new(), Vec::new());
        for r in &rows {
            if r.get("hidden").and_then(Value::as_i64) == Some(1) {
                hidden.push(row(r));
            } else {
                shown.push(row(r));
            }
        }
        Ok((shown, hidden))
    })
    .await
}

/// 取引に出す調べもの (この取引から外したものは除く)。新しく入れた順。
pub async fn for_deal(
    audit: &AuditDb,
    deal_id: &str,
    company_ids: &[String],
) -> Result<Vec<IndeedSet>, String> {
    for_deal_with_hidden(audit, deal_id, company_ids)
        .await
        .map(|(shown, _)| shown)
}

/// 取引ごとの調べもの (今日の MTG のように、取引をまとめて出す画面)。1 回の読み取りで全部の取引の分を読む。
/// `deals` は (取引の番号, 取引の会社の番号)。取引から外したものは除く。
pub async fn for_deals(
    audit: &AuditDb,
    deals: &[(String, Vec<String>)],
) -> Result<HashMap<String, Vec<IndeedSet>>, String> {
    if deals.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<String> = deals.iter().map(|(d, _)| d.clone()).collect();
    let mut keys: Vec<String> = deals
        .iter()
        .flat_map(|(_, c)| c.iter().map(|c| format!("hs:{c}")))
        .collect();
    keys.sort();
    keys.dedup();
    let (rows, hidden, links) = blocking(audit, move |t| {
        let marks = |from: usize, n: usize| {
            (from..from + n)
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut sql = format!(
            "SELECT {COLUMNS} FROM flow_indeed_sets WHERE deal_id IN ({0}) \
             OR set_key IN (SELECT set_key FROM flow_indeed_links WHERE deal_id IN ({0}))",
            marks(1, ids.len())
        );
        if !keys.is_empty() {
            sql.push_str(&format!(
                " OR company_key IN ({})",
                marks(ids.len() + 1, keys.len())
            ));
        }
        sql.push_str(" ORDER BY imported_at DESC, set_key");
        let params: Vec<&dyn ToSqlTurso> = ids
            .iter()
            .chain(keys.iter())
            .map(|k| k as &dyn ToSqlTurso)
            .collect();
        let rows = t.query(&sql, &params)?.iter().map(row).collect::<Vec<_>>();
        let id_params: Vec<&dyn ToSqlTurso> = ids.iter().map(|k| k as &dyn ToSqlTurso).collect();
        let hidden: std::collections::HashSet<(String, String)> = t
            .query(
                &format!(
                    "SELECT deal_id, set_key FROM flow_indeed_hidden WHERE deal_id IN ({})",
                    marks(1, ids.len())
                ),
                &id_params,
            )?
            .iter()
            .map(|r| {
                let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                (s("deal_id"), s("set_key"))
            })
            .collect();
        let links: std::collections::HashSet<(String, String)> = t
            .query(
                &format!(
                    "SELECT deal_id, set_key FROM flow_indeed_links WHERE deal_id IN ({})",
                    marks(1, ids.len())
                ),
                &id_params,
            )?
            .iter()
            .map(|r| {
                let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                (s("deal_id"), s("set_key"))
            })
            .collect();
        Ok((rows, hidden, links))
    })
    .await?;
    let mut out: HashMap<String, Vec<IndeedSet>> = HashMap::new();
    for (deal, companies) in deals {
        let mine: Vec<IndeedSet> = rows
            .iter()
            .filter(|s| {
                s.deal_id.as_deref() == Some(deal.as_str())
                    || links.contains(&(deal.clone(), s.key.clone()))
                    || s.company_key
                        .as_deref()
                        .is_some_and(|k| companies.iter().any(|c| format!("hs:{c}") == k))
            })
            .filter(|s| !hidden.contains(&(deal.clone(), s.key.clone())))
            .cloned()
            .collect();
        out.insert(deal.clone(), mine);
    }
    Ok(out)
}

/// 下調べ・報告の下書きが読む。スイッチが止まっていれば `None` (読まない)。監査 DB が無ければ読めない扱い。
pub async fn read_for(
    audit: Option<&AuditDb>,
    mode: crate::flow::drafts::switch::FlowSwitchMode,
    deal_id: &str,
    company_ids: &[String],
) -> Option<Result<Vec<IndeedSet>, String>> {
    if mode != crate::flow::drafts::switch::FlowSwitchMode::Button {
        return None;
    }
    Some(match audit {
        Some(a) => for_deal(a, deal_id, company_ids).await,
        None => Err("audit".into()),
    })
}

/// 取引の会社の番号を HubSpot から読んでから [`read_for`] する (報告の下書きなど、会社をまだ読んでいない部品)。
/// 会社を読めなければ、この取引に付いた分だけを出し、注意書きを返す。
pub async fn read_with_companies(
    hubspot: Option<&crate::hubspot::HubSpotClient>,
    audit: Option<&AuditDb>,
    mode: crate::flow::drafts::switch::FlowSwitchMode,
    deal_id: &str,
) -> (Option<Result<Vec<IndeedSet>, String>>, Option<String>) {
    if mode != crate::flow::drafts::switch::FlowSwitchMode::Button {
        return (None, None);
    }
    let ids = match hubspot {
        Some(hs) => hs
            .batch_association_ids_complete("deals", "companies", &[deal_id.to_string()])
            .await
            .ok()
            .map(|mut m| m.remove(deal_id).unwrap_or_default()),
        None => None,
    };
    let note = ids.is_none().then(|| {
        "取引の会社を読めなかったため、Indeed の一覧はこの取引に付いた分だけを出しています"
            .to_string()
    });
    (
        read_for(audit, mode, deal_id, &ids.unwrap_or_default()).await,
        note,
    )
}

/// 人が選ぶ一覧 (会社が決められず、まだどの取引にも付いていない調べもの。職種×地域は付けた後も残る。
/// 直近 [`PENDING_DAYS`] 日の新しい [`PENDING_LIMIT`] 件)。同じもとの鍵 (同じ名前など) の調べものが付いている
/// 取引も添える (別の会社のことがあるため)。2 つ目は、出さなかった分の件数。
pub async fn pending(audit: &AuditDb) -> Result<(Vec<IndeedSet>, u32), String> {
    let since = (chrono::Utc::now() - chrono::Duration::days(PENDING_DAYS))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let limit = PENDING_LIMIT as i64;
    blocking(audit, move |t| {
        let mut sets: Vec<IndeedSet> = t
            .query(
                &format!(
                    "SELECT {COLUMNS} FROM flow_indeed_sets WHERE deal_id IS NULL AND company_key IS NULL \
                     AND imported_at >= ?1 ORDER BY imported_at DESC, set_key LIMIT ?2"
                ),
                &[&since, &limit],
            )?
            .iter()
            .map(row)
            .collect();
        let total = t
            .query(
                "SELECT COUNT(*) AS n FROM flow_indeed_sets WHERE deal_id IS NULL AND company_key IS NULL \
                 AND imported_at >= ?1",
                &[&since],
            )?
            .first()
            .and_then(|r| r.get("n").and_then(Value::as_i64))
            .unwrap_or(0);
        let more = (total.max(0) as usize).saturating_sub(sets.len()) as u32;
        let mut bases: Vec<String> = sets.iter().map(|s| s.base_key.clone()).collect();
        bases.sort();
        bases.dedup();
        if bases.is_empty() {
            return Ok((sets, more));
        }
        let marks: Vec<String> = (1..=bases.len()).map(|i| format!("?{i}")).collect();
        let params: Vec<&dyn ToSqlTurso> = bases.iter().map(|k| k as &dyn ToSqlTurso).collect();
        let mut attached: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for r in t.query(
            &format!(
                "SELECT base_key, deal_id FROM flow_indeed_sets WHERE deal_id IS NOT NULL AND base_key IN ({0}) \
                 UNION SELECT s.base_key, l.deal_id FROM flow_indeed_links l JOIN flow_indeed_sets s ON s.set_key = l.set_key \
                 WHERE s.base_key IN ({0})",
                marks.join(", ")
            ),
            &params,
        )? {
            let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            attached.entry(s("base_key")).or_default().push(s("deal_id"));
        }
        for s in &mut sets {
            let mut deals = attached.get(&s.base_key).cloned().unwrap_or_default();
            deals.sort();
            deals.dedup();
            s.same_base_deals = deals;
        }
        Ok((sets, more))
    })
    .await
}

/// 付けた・外した結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOutcome {
    Done,
    /// もう別の取引に付いている・この取引に出ていない・無い
    Gone,
}

fn trail(a: &AuditDb, who: &Importer, deal: &str, key: &str, op: &str) {
    let meta = serde_json::json!({ "set_key": log_key(key), "op": op }).to_string();
    if !crate::audit::dao::insert_activity(
        a,
        &who.account_id,
        &who.session_id,
        "flow_indeed_assign",
        "deal",
        deal,
        &meta,
    ) {
        tracing::warn!("flow: Indeed の一覧を付け替えた跡を残せませんでした");
    }
}

/// 人が選んだ調べものを取引に付ける (まだどこにも付いておらず、会社の番号も無いものだけ)。
pub async fn assign(
    audit: &AuditDb,
    set_key: &str,
    deal_id: &str,
    who: &Importer,
) -> Result<AssignOutcome, String> {
    let (key, deal, who, a) = (
        set_key.to_string(),
        deal_id.to_string(),
        who.clone(),
        audit.clone(),
    );
    blocking(audit, move |t| {
        let now = crate::audit::now_iso8601();
        // 職種×地域は、ほかの取引でも使えるように付けた取引を別に持つ (一覧に残る)
        let linked = t.query(
            "INSERT INTO flow_indeed_links (deal_id, set_key, linked_by, linked_at) \
             SELECT ?1, set_key, ?2, ?3 FROM flow_indeed_sets WHERE set_key = ?4 AND kind = 'market' AND company_key IS NULL \
             ON CONFLICT(deal_id, set_key) DO NOTHING RETURNING set_key",
            &[&deal, &who.email, &now, &key],
        )?;
        if !linked.is_empty() {
            trail(&a, &who, &deal, &key, "link");
            return Ok(AssignOutcome::Done);
        }
        let rows = t.query(
            "UPDATE flow_indeed_sets SET deal_id = ?1, assigned_by = ?2, assigned_at = ?3 \
             WHERE set_key = ?4 AND deal_id IS NULL AND company_key IS NULL AND kind NOT IN ('table', 'market') RETURNING set_key",
            &[&deal, &who.email, &now, &key],
        )?;
        if rows.is_empty() {
            return Ok(AssignOutcome::Gone);
        }
        trail(&a, &who, &deal, &key, "assign");
        Ok(AssignOutcome::Done)
    })
    .await
}

/// この取引から外す。
///
/// - 職種×地域 → この取引の分だけ外す (一覧とほかの取引には残る)
/// - 人が付けた調べもの → 人が選ぶ一覧に戻す
/// - 貼り付けた表 → 消す
/// - 会社の番号で出ているもの → この取引に出さない印を残す (入れ直しても戻らない。[`restore`] で戻す)
///
/// `company_ids` は取引の会社の番号 (会社の番号で出ているかを確かめる)。
pub async fn remove_from_deal(
    audit: &AuditDb,
    set_key: &str,
    deal_id: &str,
    company_ids: &[String],
    who: &Importer,
) -> Result<AssignOutcome, String> {
    let (key, deal, who, a) = (
        set_key.to_string(),
        deal_id.to_string(),
        who.clone(),
        audit.clone(),
    );
    let companies: Vec<String> = company_ids.iter().map(|c| format!("hs:{c}")).collect();
    blocking(audit, move |t| {
        let now = crate::audit::now_iso8601();
        let unlinked = t.query(
            "DELETE FROM flow_indeed_links WHERE deal_id = ?1 AND set_key = ?2 RETURNING set_key",
            &[&deal, &key],
        )?;
        if !unlinked.is_empty() {
            trail(&a, &who, &deal, &key, "unlink");
            return Ok(AssignOutcome::Done);
        }
        let back = t.query(
            "UPDATE flow_indeed_sets SET deal_id = NULL, assigned_by = ?1, assigned_at = ?2 \
             WHERE set_key = ?3 AND deal_id = ?4 AND company_key IS NULL AND kind <> 'table' RETURNING set_key",
            &[&who.email, &now, &key, &deal],
        )?;
        if !back.is_empty() {
            trail(&a, &who, &deal, &key, "detach");
            return Ok(AssignOutcome::Done);
        }
        let gone = t.query(
            "DELETE FROM flow_indeed_sets WHERE set_key = ?1 AND deal_id = ?2 AND kind = 'table' RETURNING set_key",
            &[&key, &deal],
        )?;
        if !gone.is_empty() {
            trail(&a, &who, &deal, &key, "remove");
            return Ok(AssignOutcome::Done);
        }
        // 会社の番号でこの取引に出ているものだけに印を付ける
        let marks: Vec<String> = (2..2 + companies.len()).map(|i| format!("?{i}")).collect();
        if companies.is_empty() {
            return Ok(AssignOutcome::Gone);
        }
        let mut params: Vec<&dyn ToSqlTurso> = vec![&key];
        params.extend(companies.iter().map(|k| k as &dyn ToSqlTurso));
        let shown = t.query(
            &format!(
                "SELECT set_key FROM flow_indeed_sets WHERE set_key = ?1 AND company_key IN ({})",
                marks.join(", ")
            ),
            &params,
        )?;
        if shown.is_empty() {
            return Ok(AssignOutcome::Gone);
        }
        let hid = t.query(
            "INSERT INTO flow_indeed_hidden (deal_id, set_key, hidden_by, hidden_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(deal_id, set_key) DO NOTHING RETURNING set_key",
            &[&deal, &key, &who.email, &now],
        )?;
        if hid.is_empty() {
            return Ok(AssignOutcome::Gone);
        }
        trail(&a, &who, &deal, &key, "hide");
        Ok(AssignOutcome::Done)
    })
    .await
}

/// この取引から外した印を消して、また出す。
pub async fn restore(
    audit: &AuditDb,
    set_key: &str,
    deal_id: &str,
    who: &Importer,
) -> Result<AssignOutcome, String> {
    let (key, deal, who, a) = (
        set_key.to_string(),
        deal_id.to_string(),
        who.clone(),
        audit.clone(),
    );
    blocking(audit, move |t| {
        let rows = t.query(
            "DELETE FROM flow_indeed_hidden WHERE deal_id = ?1 AND set_key = ?2 RETURNING set_key",
            &[&deal, &key],
        )?;
        if rows.is_empty() {
            return Ok(AssignOutcome::Gone);
        }
        trail(&a, &who, &deal, &key, "restore");
        Ok(AssignOutcome::Done)
    })
    .await
}

// ---------------------------------------------------------------------------
// 出し方 (下調べ・報告の下書き・MTG の準備で同じもの)
// ---------------------------------------------------------------------------

/// 何も無いときの文。
pub const EMPTY_TEXT: &str = "まだありません（無くても進められます）";
/// 欄の名前
pub const FIELD_LABEL: &str = "Indeed の一覧（人が集めた）";
/// 1 枚に並べる求人の数 (調べもの 1 つ・区分ごと)
const SHOW_PER_SIDE: usize = 5;

fn side_label(kind: IndeedKind, side: IndeedSide) -> &'static str {
    match (kind, side) {
        (_, IndeedSide::Own) => "相手の会社の求人",
        (IndeedKind::Market, IndeedSide::Rival) => "この職種・地域の求人（競合）",
        (_, IndeedSide::Rival) => "競合の求人",
        (_, IndeedSide::Check) => "同じ会社か確かめが要る求人",
    }
}

fn short_who(email: &str) -> &str {
    email.split('@').next().unwrap_or(email)
}

fn when(iso: &str) -> String {
    collected_jst(iso, true)
}

/// だれが・いつ集めた (入れた) か
pub fn provenance(s: &IndeedSet) -> String {
    let mut parts = Vec::new();
    if !s.collected_at().is_empty() {
        parts.push(format!("{} に集めた", s.collected_at()));
    }
    parts.push(format!(
        "{} が {} に入れた",
        short_who(&s.imported_by),
        when(&s.imported_at)
    ));
    if !s.assigned_by.is_empty() && s.deal_id.is_some() {
        parts.push(format!("{} がこの取引に付けた", short_who(&s.assigned_by)));
    }
    if !s.file_name.is_empty() {
        parts.push(format!("ファイル: {}", s.file_name));
    }
    parts.join("・")
}

/// 調べもの 1 つの見出し (区分ごとの件数・0 件・途中)
pub fn headline(s: &IndeedSet) -> String {
    if s.is_zero() {
        return if s.search_done == Some(false) {
            "調べたが 0 件（検索は途中）".into()
        } else {
            "調べたが 0 件".into()
        };
    }
    if !s.has_jobs {
        return match s.searched {
            Some(n) => format!("検索で {n} 件（求人の一覧はまだ入っていません）"),
            None => "求人の一覧はまだ入っていません".into(),
        };
    }
    let mut parts: Vec<String> = [IndeedSide::Own, IndeedSide::Rival, IndeedSide::Check]
        .iter()
        .filter_map(|&side| {
            let n = s.count(side);
            (n > 0).then(|| format!("{} {n} 件", side_label(s.kind, side)))
        })
        .collect();
    if s.search_done == Some(false) {
        parts.push("検索は途中".into());
    }
    if s.rechecked_zero() {
        parts.push(format!("{} に調べ直して 0 件", s.searched_at));
    }
    parts.join("・")
}

fn job_line(j: &IndeedJob) -> String {
    [&j.title, &j.company, &j.location, &j.salary, &j.employment]
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(" / ")
}

fn set_title(s: &IndeedSet) -> String {
    let label = if s.label.is_empty() {
        s.company_name.as_str()
    } else {
        s.label.as_str()
    };
    if label.is_empty() {
        s.kind.label().to_string()
    } else {
        format!("{}: {label}", s.kind.label())
    }
}

/// 並べる順: 会社で調べた → 公式 → 職種と地域 → 表、その中は入れた日の新しい順 (読んだ順のまま)
fn sorted(sets: &[IndeedSet]) -> Vec<&IndeedSet> {
    let rank = |k: IndeedKind| match k {
        IndeedKind::Company => 0,
        IndeedKind::Official => 1,
        IndeedKind::Market => 2,
        IndeedKind::Table => 3,
    };
    let mut v: Vec<&IndeedSet> = sets.iter().collect();
    v.sort_by_key(|s| rank(s.kind));
    v
}

/// 欄にする (label, current, source)。読めなかったときは `Err` の文を 1 つの欄にする。
pub fn fields(read: &Result<Vec<IndeedSet>, String>) -> Vec<(String, String, String)> {
    let sets = match read {
        Err(_) => {
            return vec![(
                FIELD_LABEL.into(),
                "読めませんでした（無いとは限りません）".into(),
                "人が入れた Indeed の一覧（HR_HR の記録）".into(),
            )]
        }
        Ok(s) if s.is_empty() => {
            return vec![(
                FIELD_LABEL.into(),
                EMPTY_TEXT.into(),
                "人が入れた Indeed の一覧（HR_HR の記録）。下の「Indeed の一覧を入れる」から入れられます".into(),
            )]
        }
        Ok(s) => s,
    };
    let mut out = Vec::new();
    for s in sorted(sets) {
        out.push((
            format!("Indeed（{}）", set_title(s)),
            headline(s),
            provenance(s),
        ));
        for side in [IndeedSide::Own, IndeedSide::Rival, IndeedSide::Check] {
            let jobs: Vec<&IndeedJob> = s.jobs.iter().filter(|j| j.side == Some(side)).collect();
            for j in jobs.iter().take(SHOW_PER_SIDE) {
                out.push((
                    side_label(s.kind, side).into(),
                    job_line(j),
                    if j.url.is_empty() {
                        j.posted.clone()
                    } else {
                        j.url.clone()
                    },
                ));
            }
            if jobs.len() > SHOW_PER_SIDE {
                out.push((
                    side_label(s.kind, side).into(),
                    format!("ほか {} 件", jobs.len() - SHOW_PER_SIDE),
                    String::new(),
                ));
            }
        }
    }
    out
}

/// 本文 (下調べの 1 枚) の節。
pub fn body(read: &Result<Vec<IndeedSet>, String>) -> String {
    let mut out = String::from("■ Indeed の一覧（人が集めた）\n");
    match read {
        Err(_) => out.push_str("読めませんでした（無いとは限りません）\n"),
        Ok(s) if s.is_empty() => out.push_str(&format!("{EMPTY_TEXT}\n")),
        Ok(sets) => {
            for s in sorted(sets) {
                out.push_str(&format!(
                    "［{}］ {}\n（{}）\n",
                    set_title(s),
                    headline(s),
                    provenance(s)
                ));
                for side in [IndeedSide::Own, IndeedSide::Rival, IndeedSide::Check] {
                    let jobs: Vec<&IndeedJob> =
                        s.jobs.iter().filter(|j| j.side == Some(side)).collect();
                    if jobs.is_empty() {
                        continue;
                    }
                    out.push_str(&format!(
                        "{}（{} 件）\n",
                        side_label(s.kind, side),
                        jobs.len()
                    ));
                    for j in jobs.iter().take(SHOW_PER_SIDE) {
                        out.push_str(&format!("・{}\n", job_line(j)));
                    }
                    if jobs.len() > SHOW_PER_SIDE {
                        out.push_str(&format!("・ほか {} 件\n", jobs.len() - SHOW_PER_SIDE));
                    }
                }
            }
        }
    }
    out
}

/// MTG の準備 (今日の MTG) のカードに添える要約。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ReminderIndeed")]
pub struct IndeedSummary {
    /// 調べものの数
    pub sets: u32,
    pub own: u32,
    pub rival: u32,
    pub check: u32,
    /// 調べたが 0 件の調べもの
    pub zero: u32,
    /// 一番新しく集めた日時
    pub collected_at: String,
    /// 一番新しく入れた人
    pub imported_by: String,
}

pub fn summary(sets: &[IndeedSet]) -> Option<IndeedSummary> {
    if sets.is_empty() {
        return None;
    }
    let sum = |side| sets.iter().map(|s| s.count(side) as u32).sum();
    let newest = sets.iter().max_by(|a, b| a.imported_at.cmp(&b.imported_at));
    Some(IndeedSummary {
        sets: sets.len() as u32,
        own: sum(IndeedSide::Own),
        rival: sum(IndeedSide::Rival),
        check: sum(IndeedSide::Check),
        zero: sets.iter().filter(|s| s.is_zero()).count() as u32,
        collected_at: sets
            .iter()
            .map(|s| s.collected_at().to_string())
            .max()
            .unwrap_or_default(),
        imported_by: newest
            .map(|s| short_who(&s.imported_by).to_string())
            .unwrap_or_default(),
    })
}

/// 画面に返す、この取引の Indeed の一覧と人が選ぶ一覧。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "FlowIndeedDealResponse")]
pub struct IndeedDealResponse {
    /// スイッチが入っているか (入っていなければ、ほかは空)
    pub enabled: bool,
    pub sets: Vec<IndeedSet>,
    /// この取引から外したもの (会社の番号で出るもの。戻せる)
    pub hidden: Vec<IndeedSet>,
    pub pending: Vec<IndeedSet>,
    /// 人が選ぶ一覧に出さなかった分 (新しい [`PENDING_LIMIT`] 件だけを出す)
    pub pending_more: u32,
}

pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    IndeedDealResponse::export_all(cfg).expect("IndeedDealResponse");
    IndeedImportResponse::export_all(cfg).expect("IndeedImportResponse");
    IndeedSummary::export_all(cfg).expect("ReminderIndeed");
}

#[cfg(test)]
#[path = "indeed_tests.rs"]
mod tests;
