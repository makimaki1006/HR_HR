//! 読み替えの層: 顧客の採用管理表の 1 行を、HubSpot の応募 (0-421) の型にそろえる。
//!
//! シートの書き方は顧客ごとに少しずつ違う (見出しの言い方・列の並び・日付の書き方・氏名の表記・ステータスの言い方)。
//! ここで次のようにそろえ、そろえられない値は HubSpot に送らずに「保留」として返す。
//!
//! - 見出し: 言い換えの表 (`aliases.json` の `headers`) で探す。括弧書き・注記 (「電話番号（携帯）」「氏名※」) は除いて比べる。
//!   位置は決め打ちしない。氏名と電話番号の見出しが同じ行に無いタブは対象外
//! - 日付: Sheets から日付の通し番号 (`SERIAL_NUMBER`) で読むので、表示の違い (「4/10」「2026/04/10」) は消える。
//!   文字で書かれた日付は「2026/4/10」「2026-04-10」「2026年4月10日(金)14:00」「R8.4.10」「20260410」「4/10」「4月10日」を読む。
//!   年の無い日付は、応募受付日なら今日より前の直近、選考の日付なら応募受付日より後の直近の年にする
//! - 時刻: 通し番号の小数部分 (0.5 = 12:00)、「10:30」「10時」「10時半」「午後2時」「14:00〜」、0〜23 の数 (「14」= 14:00)。
//!   数字の無い文字 (「未定」) は時刻なし。時間の列が空で、日付のマスに時刻があればそれを使う
//! - 電話番号: 数字だけを取り出し、下 9 桁で比べる (区切り・先頭の改行・+81 の違いを消す)
//! - 氏名: 全角/半角をそろえ (NFKC)、空白と改行を除き、英字は小文字にして比べる。
//!   ローマ字・カナの氏名とフリガナの列は、ローマ字の読み (ヘボン式/訓令式・長音・促音の違いを消す) にそろえ、
//!   HubSpot のカナと比べる (姓名の順は問わない)
//! - 年齢: 「30」「30歳」「３０才」「30歳(1996年…生まれ)/男性」の先頭の数。氏名の表記が比べられないときの確かめに使う
//!   (HubSpot には送らない。読めなくても保留にしない)
//! - ステータス: 言い換えの表 (`aliases.json` の `status`) の完全一致、無ければ「含む」の決まりを上から順に当てる
//!
//! 値そのものはログ・保留の理由に入れない (個人情報)。保留は行番号・項目・理由だけを持つ。

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime};
use serde::Deserialize;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

/// HubSpot の応募 ID を持たせる列の見出し (採用管理表の右端に足して隠す)
pub const ID_HEADER: &str = "HubSpot応募ID";
/// 見出しの行を探す範囲 (上から)
const MAX_HEADER_SCAN: usize = 10;

/// シートのマス (Sheets の `UNFORMATTED_VALUE` + `SERIAL_NUMBER`)
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
}

impl Cell {
    pub fn from_json(v: &Value) -> Self {
        match v {
            Value::Null => Cell::Empty,
            Value::Bool(b) => Cell::Bool(*b),
            Value::Number(n) => n.as_f64().map(Cell::Number).unwrap_or(Cell::Empty),
            Value::String(s) if s.trim().is_empty() => Cell::Empty,
            Value::String(s) => Cell::Text(s.clone()),
            other => Cell::Text(other.to_string()),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Cell::Empty => String::new(),
            Cell::Number(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", *n as i64),
            Cell::Number(n) => n.to_string(),
            Cell::Text(s) => s.clone(),
            Cell::Bool(b) => b.to_string(),
        }
    }
}

/// `values.get` の `values` (行の配列) をマスの表にする
pub fn grid_from_json(values: &Value) -> Vec<Vec<Cell>> {
    values
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|r| {
                    r.as_array()
                        .map(|cells| cells.iter().map(Cell::from_json).collect())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 言い換えの表
// ---------------------------------------------------------------------------

/// 見出しとステータスの言い換え。正本は `aliases.json` (調整はこのファイルだけを直す)
#[derive(Debug, Deserialize)]
struct Aliases {
    /// 項目 → 見出しの言い方 (先に書いたものを優先。同じ行に 2 つあれば先のほうを読む)
    headers: HashMap<String, Vec<String>>,
    status: StatusAliases,
    /// 読むタブの名前に含まれる文字 (どれかを含めば読む。見出しが合わなければそのタブは対象外になる)
    tabs: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct StatusAliases {
    /// 言い方 → ステータス (完全一致)
    exact: HashMap<String, String>,
    /// [含む文字, ステータス] を上から順に当てる
    contains: Vec<(String, String)>,
}

static ALIASES: LazyLock<Aliases> = LazyLock::new(|| {
    let mut a: Aliases =
        serde_json::from_str(include_str!("aliases.json")).expect("aliases.json の形が違います");
    for v in a.headers.values_mut() {
        for h in v.iter_mut() {
            *h = norm_header(h);
        }
    }
    a.status.exact = a
        .status
        .exact
        .into_iter()
        .map(|(k, v)| (norm_text(&k), v))
        .collect();
    for (k, _) in a.status.contains.iter_mut() {
        *k = norm_text(k);
    }
    a
});

/// 読むタブか (名前に `aliases.json` の `tabs` のどれかを含む)
pub fn is_target_tab(title: &str) -> bool {
    let t = norm_text(title);
    ALIASES.tabs.iter().any(|k| t.contains(&norm_text(k)))
}

fn header_aliases(key: &str) -> &'static [String] {
    ALIASES.headers.get(key).map(Vec::as_slice).unwrap_or(&[])
}

// ---------------------------------------------------------------------------
// 列の対応
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Field {
    Received,
    Name,
    Kana,
    Phone,
    Age,
    Interview1,
    Interview1Time,
    Interview2,
    Interview2Time,
    Offer,
    Join,
    Status,
    ApplicantId,
}

impl Field {
    /// 画面・ログに出す項目名
    pub fn label(self) -> &'static str {
        match self {
            Field::Received => "応募受付日",
            Field::Name => "氏名",
            Field::Kana => "フリガナ",
            Field::Phone => "電話番号",
            Field::Age => "年齢",
            Field::Interview1 => "一次面接の日付",
            Field::Interview1Time => "一次面接の時間",
            Field::Interview2 => "二次面接の日付",
            Field::Interview2Time => "二次面接の時間",
            Field::Offer => "内定の日付",
            Field::Join => "入社の日付",
            Field::Status => "ステータス",
            Field::ApplicantId => ID_HEADER,
        }
    }

    /// `aliases.json` の `headers` の鍵
    fn alias_key(self) -> &'static str {
        match self {
            Field::Received => "received",
            Field::Name => "name",
            Field::Kana => "kana",
            Field::Phone => "phone",
            Field::Age => "age",
            Field::Interview1 => "interview1",
            Field::Interview2 => "interview2",
            Field::Offer => "offer",
            Field::Join => "join",
            Field::Status => "status",
            Field::Interview1Time | Field::Interview2Time => "time",
            Field::ApplicantId => "applicant_id",
        }
    }
}

/// タブの列の対応。列番号は 0 始まり
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// 見出しの行 (0 始まり)
    pub header_row: usize,
    pub cols: HashMap<Field, usize>,
    /// 見出しの行の幅 (ID の列を足す位置の目安)
    pub header_width: usize,
    /// 同じ見出しが 2 か所以上あって読まなかった項目
    pub ambiguous: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    /// 見出しの行が見つからない (氏名・電話番号が同じ行に無い)
    NoHeader,
    /// 同じ見出しが 2 か所以上ある (どちらを読むか決められない)
    Duplicate(&'static str),
}

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LayoutError::NoHeader => {
                write!(f, "見出しの行（氏名・電話番号）が見つかりません")
            }
            LayoutError::Duplicate(h) => write!(f, "見出し「{h}」が2か所以上あります"),
        }
    }
}

/// 全角/半角をそろえ、空白を除く
fn norm_text(s: &str) -> String {
    s.nfkc().filter(|c| !c.is_whitespace()).collect()
}

// 見出しの括弧書き・注記 (「電話番号(携帯)」「氏名※必須」「応募日*」「【必須】氏名」)
static HEADER_NOTE_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\([^)]*\)|【[^】]*】|\[[^\]]*\]|※.*$|\*+$").expect("valid regex")
});

fn norm_header(s: &str) -> String {
    let t = norm_text(s);
    HEADER_NOTE_RE.replace_all(&t, "").to_string()
}

/// 見出しの行で、`field` の言い方に当たる列。言い方の表で先にあるものを優先する。
/// 同じ言い方が 2 列以上なら決められないので `Err` (氏名・電話番号ならタブごと対象外、ほかの項目はその項目だけ読まない)
fn find_col(headers: &[String], field: Field) -> Result<Option<usize>, LayoutError> {
    for alias in header_aliases(field.alias_key()) {
        let hits: Vec<usize> = headers
            .iter()
            .enumerate()
            .filter(|(_, h)| *h == alias)
            .map(|(i, _)| i)
            .collect();
        match hits.len() {
            0 => continue,
            1 => return Ok(Some(hits[0])),
            _ => return Err(LayoutError::Duplicate(field.label())),
        }
    }
    Ok(None)
}

/// 見出しの行と列を探す。
///
/// 採用管理表のひな形では、選考の段階 (一次面接・二次面接・内定・入社) の見出しはチェックの列にあり、
/// 日付はその右の見出しの空いた列、時間はさらに右の「時間」の列にある。チェックの列は日付から数式で作られる。
/// 段階の見出しの右が空いていなければ、見出しの列そのものを日付の列とみなす (「一次面接日」の列など)。
pub fn detect_layout(grid: &[Vec<Cell>]) -> Result<Layout, LayoutError> {
    let row_headers =
        |r: usize| -> Vec<String> { grid[r].iter().map(|c| norm_header(&c.text())).collect() };
    let header_row = (0..grid.len().min(MAX_HEADER_SCAN))
        .find(|&r| {
            let h = row_headers(r);
            [Field::Name, Field::Phone]
                .iter()
                .all(|f| header_aliases(f.alias_key()).iter().any(|a| h.contains(a)))
        })
        .ok_or(LayoutError::NoHeader)?;
    let headers = row_headers(header_row);
    let blank = |i: usize| headers.get(i).map(|h| h.is_empty()).unwrap_or(true);
    let date_col = |label_col: usize| {
        if blank(label_col + 1) {
            label_col + 1
        } else {
            label_col
        }
    };
    // 段階の日付の右にある「時間」(見出しが「時間」の列は何か所もあるので、日付のすぐ右だけを見る)
    let time_col = |date: usize| {
        headers
            .get(date + 1)
            .filter(|h| header_aliases("time").contains(h))
            .map(|_| date + 1)
    };

    let mut cols = HashMap::new();
    let mut ambiguous = Vec::new();
    let mut optional = |field: Field| match find_col(&headers, field) {
        Ok(c) => c,
        Err(_) => {
            ambiguous.push(field);
            None
        }
    };
    for field in [Field::Name, Field::Phone] {
        if let Some(c) = find_col(&headers, field)? {
            cols.insert(field, c);
        }
    }
    for field in [
        Field::Received,
        Field::Kana,
        Field::Age,
        Field::Status,
        Field::ApplicantId,
    ] {
        if let Some(c) = optional(field) {
            cols.insert(field, c);
        }
    }
    for (field, time_field) in [
        (Field::Interview1, Some(Field::Interview1Time)),
        (Field::Interview2, Some(Field::Interview2Time)),
        (Field::Offer, None),
        (Field::Join, None),
    ] {
        if let Some(label) = optional(field) {
            let d = date_col(label);
            cols.insert(field, d);
            if let (Some(tf), Some(t)) = (time_field, time_col(d)) {
                cols.insert(tf, t);
            }
        }
    }
    Ok(Layout {
        header_row,
        cols,
        header_width: headers.len(),
        ambiguous,
    })
}

// ---------------------------------------------------------------------------
// 値の読み替え
// ---------------------------------------------------------------------------

/// シートのステータス。ひな形の 9 択に、顧客が使っている細かい言い方 (書類不採用・面接後辞退など) を足したもの。
/// 言い方からこのどれかへの寄せ方は `aliases.json` に書く
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetStatus {
    Contacted,
    WaitingContact,
    Selecting,
    /// 面接日が決まった (「面接日時確定」)
    InterviewFixed,
    /// 面接が終わった (「面接済」)
    Interviewed,
    WaitingAcceptance,
    Hired,
    Rejected,
    DocRejected,
    InterviewRejected,
    Declined,
    /// 面接の前の辞退 (ひな形の「面接辞退」・「面接前辞退」)
    InterviewDeclined,
    DeclinedAfterInterview,
    OfferDeclined,
    /// 連絡がつかない (「音信不通」「返信なし」)。辞退と同じに扱う (案)
    NoResponse,
    OutOfPersona,
}

impl SheetStatus {
    fn from_key(k: &str) -> Option<Self> {
        Some(match k {
            "contacted" => SheetStatus::Contacted,
            "waiting_contact" => SheetStatus::WaitingContact,
            "selecting" => SheetStatus::Selecting,
            "interview_fixed" => SheetStatus::InterviewFixed,
            "interviewed" => SheetStatus::Interviewed,
            "waiting_acceptance" => SheetStatus::WaitingAcceptance,
            "hired" => SheetStatus::Hired,
            "rejected" => SheetStatus::Rejected,
            "doc_rejected" => SheetStatus::DocRejected,
            "interview_rejected" => SheetStatus::InterviewRejected,
            "declined" => SheetStatus::Declined,
            "interview_declined" => SheetStatus::InterviewDeclined,
            "declined_after_interview" => SheetStatus::DeclinedAfterInterview,
            "offer_declined" => SheetStatus::OfferDeclined,
            "no_response" => SheetStatus::NoResponse,
            "out_of_persona" => SheetStatus::OutOfPersona,
            _ => return None,
        })
    }

    pub fn parse(s: &str) -> Option<Self> {
        let t = norm_text(s);
        if t.is_empty() {
            return None;
        }
        if let Some(k) = ALIASES.status.exact.get(&t) {
            return Self::from_key(k);
        }
        ALIASES
            .status
            .contains
            .iter()
            .find(|(part, _)| t.contains(part.as_str()))
            .and_then(|(_, k)| Self::from_key(k))
    }
}

/// 送らずに残した値。値そのものは持たない
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    pub field: Field,
    pub reason: &'static str,
}

/// Google スプレッドシートの日付の起点 (通し番号 0 = 1899-12-30)
fn serial_epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(1899, 12, 30).expect("valid date")
}

fn plausible(d: NaiveDate) -> bool {
    (2000..=2100).contains(&d.year())
}

/// 年の無い日付の年を決める手がかり
#[derive(Debug, Clone, Copy)]
pub enum Anchor {
    /// 応募受付日: 今日 (+31 日まで) より前の直近
    Before(NaiveDate),
    /// 選考の日付: 応募受付日 (−31 日まで) より後の直近
    After(NaiveDate),
    /// 応募受付日が分からないとき: 今日にいちばん近い年
    Near(NaiveDate),
}

impl Anchor {
    fn pick_year(self, m: u32, d: u32) -> Result<NaiveDate, &'static str> {
        let base = match self {
            Anchor::Before(t) | Anchor::After(t) | Anchor::Near(t) => t,
        };
        let cands: Vec<NaiveDate> = (base.year() - 1..=base.year() + 1)
            .filter_map(|y| NaiveDate::from_ymd_opt(y, m, d))
            .collect();
        if cands.is_empty() {
            return Err("存在しない日付です");
        }
        let slack = Duration::days(31);
        let pick = match self {
            Anchor::Before(t) => cands.iter().filter(|c| **c <= t + slack).max(),
            Anchor::After(t) => cands.iter().filter(|c| **c >= t - slack).min(),
            Anchor::Near(t) => cands.iter().min_by_key(|c| (**c - t).num_days().abs()),
        };
        pick.copied().ok_or("年を決められない日付です")
    }
}

/// 日付 (と、同じマスに書かれていれば時刻)
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct When {
    pub date: NaiveDate,
    pub time: Option<NaiveTime>,
}

/// 日付のマスを読む。空なら `Ok(None)`
pub fn parse_when(cell: &Cell, anchor: Anchor) -> Result<Option<When>, &'static str> {
    match cell {
        Cell::Empty => Ok(None),
        Cell::Bool(_) => Err("日付の欄にチェックが入っています"),
        Cell::Number(n) => {
            // 20260410 のような 8 桁の数
            if n.fract() == 0.0 && (20_000_101.0..=21_001_231.0).contains(n) {
                let v = *n as u32;
                return NaiveDate::from_ymd_opt((v / 10000) as i32, v / 100 % 100, v % 100)
                    .map(|date| Some(When { date, time: None }))
                    .ok_or("日付として読めない数です");
            }
            if (0.0..1.0).contains(n) && *n > 0.0 {
                return Err("日付が無く時刻だけです");
            }
            let date = serial_epoch() + Duration::days(n.floor() as i64);
            if !plausible(date) {
                return Err("日付として読めない数です");
            }
            let time = if n.fract() > 0.0 { frac_time(*n) } else { None };
            Ok(Some(When { date, time }))
        }
        // 数字の無い文字 (「済」「〇」「調整中」) は日付なし (段階を終えた印だけで、送る日付が無い)
        Cell::Text(s) if !s.nfkc().any(|c| c.is_ascii_digit()) => Ok(None),
        Cell::Text(s) => parse_when_text(s, anchor).map(Some),
    }
}

fn frac_time(n: f64) -> Option<NaiveTime> {
    let mins = (n.fract().abs() * 24.0 * 60.0).round() as u32;
    if mins < 24 * 60 {
        NaiveTime::from_hms_opt(mins / 60, mins % 60, 0)
    } else {
        None
    }
}

// 年がある: 「2026/4/10」「2026-04-10」「2026.4.10」「2026年4月10日」「R8.4.10」「令和8年4月10日」
static YMD_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?s)^(?:(令和|平成|[RrHh])\s*(\d{1,2}|元)|(\d{4}))\s*[/\-.年]\s*(\d{1,2})\s*[/\-.月]\s*(\d{1,2})\s*日?(.*)$",
    )
    .expect("valid regex")
});
// 8 桁: 「20260410」
static YMD8_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?s)^(\d{4})(\d{2})(\d{2})(\D.*)?$").expect("valid regex")
});
// 年が無い: 「4/10」「4月10日」
static MD_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?s)^(\d{1,2})\s*[/\-.月]\s*(\d{1,2})\s*日?(.*)$").expect("valid regex")
});
// 日付の後ろの曜日: 「(金)」「（金曜日）」「金」
static WEEKDAY_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^\s*\(?\s*[月火水木金土日](?:曜日?)?\s*\)?").expect("valid regex")
});
// 後ろにもう 1 つ日付がある (「4/10・4/12」)
static ANOTHER_DATE_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\d{1,2}\s*[/月]\s*\d{1,2}").expect("valid regex"));
// 時刻: 「10:30」「10時」「10時30分」「10時半」「午後2時」「PM2:00」
static TIME_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(午前|午後|[AaPp][Mm])?\s*(\d{1,2})\s*(?::\s*(\d{2})|時\s*(?:(\d{1,2})\s*分?|(半))?)",
    )
    .expect("valid regex")
});

fn parse_when_text(s: &str, anchor: Anchor) -> Result<When, &'static str> {
    let t: String = s.nfkc().collect::<String>().trim().to_string();
    let (date, rest) = if let Some(c) = YMD_RE.captures(&t) {
        let num = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
        let year = match (c.get(1), c.get(2)) {
            (Some(era), Some(y)) => {
                let y: i32 = if y.as_str() == "元" {
                    1
                } else {
                    y.as_str()
                        .parse()
                        .map_err(|_| "日付として読めない文字です")?
                };
                match era.as_str() {
                    "令和" | "R" | "r" => 2018 + y,
                    _ => 1988 + y,
                }
            }
            _ => num(3).ok_or("日付として読めない文字です")? as i32,
        };
        let date = NaiveDate::from_ymd_opt(year, num(4).unwrap_or(0), num(5).unwrap_or(0))
            .filter(|d| plausible(*d))
            .ok_or("存在しない日付です")?;
        (date, c.get(6).map_or("", |m| m.as_str()).to_string())
    } else if let Some(c) = YMD8_RE.captures(&t) {
        let num = |i: usize| c[i].parse::<u32>().unwrap_or(0);
        let date = NaiveDate::from_ymd_opt(num(1) as i32, num(2), num(3))
            .filter(|d| plausible(*d))
            .ok_or("存在しない日付です")?;
        (date, c.get(4).map_or("", |m| m.as_str()).to_string())
    } else if let Some(c) = MD_RE.captures(&t) {
        let num = |i: usize| c[i].parse::<u32>().unwrap_or(0);
        let date = anchor.pick_year(num(1), num(2))?;
        (date, c.get(3).map_or("", |m| m.as_str()).to_string())
    } else {
        return Err("日付として読めない文字です");
    };
    let rest = WEEKDAY_RE.replace(&rest, "").to_string();
    if ANOTHER_DATE_RE.is_match(&rest) {
        return Err("日付が2つ以上書かれています");
    }
    let time = find_time(&rest)?;
    Ok(When { date, time })
}

/// 文字の中の最初の時刻。数字が無ければ `Ok(None)` (「未定」など)
fn find_time(s: &str) -> Result<Option<NaiveTime>, &'static str> {
    let t: String = s.nfkc().collect();
    let Some(c) = TIME_RE.captures(&t) else {
        return if t.chars().any(|c| c.is_ascii_digit()) {
            Err("時刻として読めない文字です")
        } else {
            Ok(None)
        };
    };
    let mut h: u32 = c[2].parse().map_err(|_| "時刻として読めない文字です")?;
    let m: u32 = if c.get(5).is_some() {
        30
    } else {
        c.get(3)
            .or_else(|| c.get(4))
            .map(|m| m.as_str().parse().unwrap_or(99))
            .unwrap_or(0)
    };
    if let Some(ap) = c.get(1) {
        let pm = ap.as_str() == "午後" || ap.as_str().eq_ignore_ascii_case("pm");
        if pm && h < 12 {
            h += 12;
        }
    }
    NaiveTime::from_hms_opt(h, m, 0)
        .map(Some)
        .ok_or("存在しない時刻です")
}

/// 時刻のマスを読む。空・数字の無い文字なら `Ok(None)`
pub fn parse_time(cell: &Cell) -> Result<Option<NaiveTime>, &'static str> {
    match cell {
        Cell::Empty => Ok(None),
        Cell::Bool(_) => Err("時間の欄にチェックが入っています"),
        // 0〜23 の整数は「時」として読む (「14」= 14:00)。小数は通し番号の時刻
        Cell::Number(n) if n.fract() == 0.0 && (0.0..24.0).contains(n) => {
            Ok(NaiveTime::from_hms_opt(*n as u32, 0, 0))
        }
        Cell::Number(n) if n.fract() != 0.0 => {
            frac_time(*n).map(Some).ok_or("時刻として読めない数です")
        }
        Cell::Number(_) => Err("時刻として読めない数です"),
        Cell::Text(s) => find_time(s),
    }
}

/// 電話番号を比べるための鍵 (数字の下 9 桁)。9 桁に満たなければ None
pub fn phone_key(s: &str) -> Option<String> {
    let digits: String = s.nfkc().filter(|c| c.is_ascii_digit()).collect();
    (digits.len() >= 9).then(|| digits[digits.len() - 9..].to_string())
}

/// 氏名を比べるための鍵
pub fn name_key(s: &str) -> Option<String> {
    let k: String = s
        .nfkc()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    (!k.is_empty()).then_some(k)
}

/// 漢字を含むか (ローマ字の読みにそろえられない)
pub fn has_kanji(s: &str) -> bool {
    s.chars().any(|c| {
        ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3400}'..='\u{4DBF}').contains(&c)
            || c == '々'
    })
}

/// カナ・ローマ字で書かれた氏名の読みの鍵 (姓名の順の 2 通り)。漢字を含む・読めない文字があれば空
pub fn reading_keys(s: &str) -> Vec<String> {
    let t: String = s.nfkc().collect();
    if has_kanji(&t) {
        return Vec::new();
    }
    let parts: Vec<String> = t
        .split(|c: char| c.is_whitespace() || matches!(c, '・' | ',' | '、' | '.'))
        .filter(|p| !p.is_empty())
        .map(kana_to_romaji)
        .collect();
    if parts.is_empty() || parts.iter().any(String::is_empty) {
        return Vec::new();
    }
    let mut out = vec![loose_romaji(&parts.concat())];
    if parts.len() > 1 {
        let rev = loose_romaji(&parts.iter().rev().cloned().collect::<String>());
        if !out.contains(&rev) {
            out.push(rev);
        }
    }
    out.retain(|k| !k.is_empty());
    out
}

/// カナをローマ字 (訓令式) に。英字はそのまま (小文字)。カナ・英字以外があれば空
fn kana_to_romaji(s: &str) -> String {
    #[rustfmt::skip]
    const TABLE: &[(char, &str)] = &[
        ('ア', "a"), ('イ', "i"), ('ウ', "u"), ('エ', "e"), ('オ', "o"),
        ('カ', "ka"), ('キ', "ki"), ('ク', "ku"), ('ケ', "ke"), ('コ', "ko"),
        ('ガ', "ga"), ('ギ', "gi"), ('グ', "gu"), ('ゲ', "ge"), ('ゴ', "go"),
        ('サ', "sa"), ('シ', "si"), ('ス', "su"), ('セ', "se"), ('ソ', "so"),
        ('ザ', "za"), ('ジ', "zi"), ('ズ', "zu"), ('ゼ', "ze"), ('ゾ', "zo"),
        ('タ', "ta"), ('チ', "ti"), ('ツ', "tu"), ('テ', "te"), ('ト', "to"),
        ('ダ', "da"), ('ヂ', "zi"), ('ヅ', "zu"), ('デ', "de"), ('ド', "do"),
        ('ナ', "na"), ('ニ', "ni"), ('ヌ', "nu"), ('ネ', "ne"), ('ノ', "no"),
        ('ハ', "ha"), ('ヒ', "hi"), ('フ', "hu"), ('ヘ', "he"), ('ホ', "ho"),
        ('バ', "ba"), ('ビ', "bi"), ('ブ', "bu"), ('ベ', "be"), ('ボ', "bo"),
        ('パ', "pa"), ('ピ', "pi"), ('プ', "pu"), ('ペ', "pe"), ('ポ', "po"),
        ('マ', "ma"), ('ミ', "mi"), ('ム', "mu"), ('メ', "me"), ('モ', "mo"),
        ('ヤ', "ya"), ('ユ', "yu"), ('ヨ', "yo"),
        ('ラ', "ra"), ('リ', "ri"), ('ル', "ru"), ('レ', "re"), ('ロ', "ro"),
        ('ワ', "wa"), ('ヰ', "i"), ('ヱ', "e"), ('ヲ', "o"), ('ン', "n"), ('ヴ', "bu"),
    ];
    let mut out = String::new();
    let mut sokuon = false;
    for ch in s.chars() {
        // ひらがな → カタカナ
        let k = if ('\u{3041}'..='\u{3096}').contains(&ch) {
            char::from_u32(ch as u32 + 0x60).unwrap_or(ch)
        } else {
            ch
        };
        match k {
            'ッ' => sokuon = true,
            'ー' => {}
            'ャ' | 'ュ' | 'ョ' => {
                if out.ends_with('i') {
                    out.pop();
                }
                out.push_str(match k {
                    'ャ' => "ya",
                    'ュ' => "yu",
                    _ => "yo",
                });
            }
            'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' => {
                if out.ends_with(['a', 'i', 'u', 'e', 'o']) {
                    out.pop();
                }
                out.push(match k {
                    'ァ' => 'a',
                    'ィ' => 'i',
                    'ゥ' => 'u',
                    'ェ' => 'e',
                    _ => 'o',
                });
            }
            _ => {
                if let Some((_, r)) = TABLE.iter().find(|(c, _)| *c == k) {
                    if sokuon {
                        out.push_str(&r[..1]);
                        sokuon = false;
                    }
                    out.push_str(r);
                } else if k.is_ascii_alphabetic() {
                    out.push(k.to_ascii_lowercase());
                } else {
                    return String::new();
                }
            }
        }
    }
    out
}

/// ローマ字の書き方の違い (ヘボン式/訓令式・長音・促音・撥音の m) を消した鍵
fn loose_romaji(s: &str) -> String {
    let mut t: String = s
        .to_ascii_lowercase()
        .chars()
        .filter(char::is_ascii_lowercase)
        .collect();
    for (a, b) in [
        ("tch", "tt"),
        ("sh", "sy"),
        ("ch", "ty"),
        ("ts", "t"),
        ("dzu", "zu"),
        ("j", "zy"),
        ("f", "h"),
        ("di", "zi"),
        ("du", "zu"),
        ("syi", "si"),
        ("tyi", "ti"),
        ("zyi", "zi"),
        ("wo", "o"),
        ("ou", "o"),
    ] {
        t = t.replace(a, b);
    }
    let chars: Vec<char> = t.chars().collect();
    let mut v = String::new();
    for (i, c) in chars.iter().enumerate() {
        // m + b/p/m (「Namba」) → n
        let c = if *c == 'm' && matches!(chars.get(i + 1), Some('b' | 'p' | 'm')) {
            'n'
        } else {
            *c
        };
        // 長音の h (「Ohno」「Satoh」)
        if c == 'h'
            && i > 0
            && chars[i - 1] == 'o'
            && !matches!(chars.get(i + 1), Some('a' | 'i' | 'u' | 'e' | 'o' | 'y'))
        {
            continue;
        }
        // 同じ字の繰り返し (oo・uu・tt・nn) は 1 つに
        if v.ends_with(c) {
            continue;
        }
        v.push(c);
    }
    v
}

static AGE_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(\d{1,3})(?:歳|才|さい)?(?:\D.*)?$").expect("valid regex")
});

/// 年齢 (「30」「30歳」「３０才」「30歳(…生まれ)/男性」の先頭の数)。読めなければ None (保留にはしない)
pub fn parse_age(cell: &Cell) -> Option<u32> {
    let n: i64 = match cell {
        Cell::Number(n) if n.fract() == 0.0 => *n as i64,
        Cell::Text(s) => AGE_RE.captures(&norm_text(s))?[1].parse().ok()?,
        _ => return None,
    };
    (15..=99).contains(&n).then_some(n as u32)
}

/// HubSpot の応募 ID として正しい形か (数字だけ)
fn applicant_id(cell: &Cell) -> Option<String> {
    let t: String = cell.text().nfkc().filter(|c| !c.is_whitespace()).collect();
    (!t.is_empty() && t.len() <= 20 && t.bytes().all(|b| b.is_ascii_digit())).then_some(t)
}

/// 読み替えた 1 行
#[derive(Debug, Clone, PartialEq)]
pub struct SheetRow {
    /// タブの名前 (採用管理表が 2 つあるシートがある)
    pub tab: String,
    /// シートの行番号 (1 始まり)
    pub row_number: usize,
    pub applicant_id: Option<String>,
    pub name_key: Option<String>,
    /// 氏名が漢字か (漢字どうしなら読みや年齢で代えずに氏名で比べる)
    pub name_has_kanji: bool,
    /// 氏名 (カナ・ローマ字のとき) とフリガナの列の読みの鍵
    pub reading_keys: Vec<String>,
    pub age: Option<u32>,
    pub phone_key: Option<String>,
    pub received: Option<NaiveDate>,
    pub status: Option<SheetStatus>,
    /// 日付と時刻 (時刻が空なら 0:00)。日本時間
    pub interview1: Option<NaiveDateTime>,
    pub interview2: Option<NaiveDateTime>,
    pub offer: Option<NaiveDate>,
    pub join: Option<NaiveDate>,
    pub holds: Vec<Hold>,
}

impl SheetRow {
    /// 面接の日付のうち新しいほう (ステージの決め方で使う)
    pub fn last_interview(&self) -> Option<NaiveDate> {
        [self.interview1, self.interview2]
            .iter()
            .flatten()
            .map(NaiveDateTime::date)
            .max()
    }
}

/// 見出しより下の、氏名の入った行を読み替える。`today` (日本時間) は年の無い日付の年を決めるのに使う
pub fn read_rows(
    tab: &str,
    grid: &[Vec<Cell>],
    layout: &Layout,
    today: NaiveDate,
) -> Vec<SheetRow> {
    let get = |row: &[Cell], f: Field| -> Cell {
        layout
            .cols
            .get(&f)
            .and_then(|&i| row.get(i))
            .cloned()
            .unwrap_or(Cell::Empty)
    };
    let mut out = Vec::new();
    for (idx, row) in grid.iter().enumerate().skip(layout.header_row + 1) {
        let name_text = get(row, Field::Name).text();
        let Some(name_key) = name_key(&name_text) else {
            continue;
        };
        let mut holds = Vec::new();
        let when = |f: Field, anchor: Anchor, holds: &mut Vec<Hold>| match parse_when(
            &get(row, f),
            anchor,
        ) {
            Ok(w) => w,
            Err(reason) => {
                holds.push(Hold { field: f, reason });
                None
            }
        };
        let received = when(Field::Received, Anchor::Before(today), &mut holds).map(|w| w.date);
        let anchor = received.map(Anchor::After).unwrap_or(Anchor::Near(today));
        let offer = when(Field::Offer, anchor, &mut holds).map(|w| w.date);
        let join = when(Field::Join, anchor, &mut holds).map(|w| w.date);
        let at = |df: Field, tf: Field, holds: &mut Vec<Hold>| -> Option<NaiveDateTime> {
            let w = when(df, anchor, holds)?;
            match parse_time(&get(row, tf)) {
                // 時間の列が空なら、日付のマスに書かれた時刻を使う
                Ok(t) => Some(w.date.and_time(t.or(w.time).unwrap_or(NaiveTime::MIN))),
                Err(reason) => {
                    // 時刻だけ読めないときも日付ごと保留にする (0:00 で送ると誤った時刻が残る)
                    holds.push(Hold { field: tf, reason });
                    None
                }
            }
        };
        let interview1 = at(Field::Interview1, Field::Interview1Time, &mut holds);
        let interview2 = at(Field::Interview2, Field::Interview2Time, &mut holds);
        let status = match get(row, Field::Status) {
            Cell::Empty => None,
            c => {
                let s = SheetStatus::parse(&c.text());
                if s.is_none() {
                    holds.push(Hold {
                        field: Field::Status,
                        reason: "ステータスが言い換えの表のどれにも当たりません",
                    });
                }
                s
            }
        };
        let mut reading = reading_keys(&name_text);
        for k in reading_keys(&get(row, Field::Kana).text()) {
            if !reading.contains(&k) {
                reading.push(k);
            }
        }
        out.push(SheetRow {
            tab: tab.to_string(),
            row_number: idx + 1,
            applicant_id: applicant_id(&get(row, Field::ApplicantId)),
            name_key: Some(name_key),
            name_has_kanji: has_kanji(&name_text),
            reading_keys: reading,
            age: parse_age(&get(row, Field::Age)),
            phone_key: phone_key(&get(row, Field::Phone).text()),
            received,
            status,
            interview1,
            interview2,
            offer,
            join,
            holds,
        });
    }
    out
}
