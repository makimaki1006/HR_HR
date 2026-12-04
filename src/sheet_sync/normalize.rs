//! 読み替えの層: 顧客の採用管理表の 1 行を、HubSpot の応募 (0-421) の型にそろえる。
//!
//! シートの書き方は顧客ごとに少しずつ違う (日付の表示・電話番号の区切り・氏名の空白・列の並び)。
//! ここで次のようにそろえ、そろえられない値は HubSpot に送らずに「保留」として返す。
//!
//! - 列: 見出しの名前で探す (位置を決め打ちしない)。必要な見出しが無い・重なるタブは対象外
//! - 日付: Sheets から日付の通し番号 (`SERIAL_NUMBER`) で読むので、表示の違い (「4/10」「2026/04/10」) は消える。
//!   文字で書かれた日付は年・月・日がそろうものだけ読む (年の無い「4/10」は保留)
//! - 時刻: 通し番号の小数部分 (0.5 = 12:00)、または「10:30」「10時」「10時30分」
//! - 電話番号: 数字だけを取り出し、下 9 桁で比べる (区切り・先頭の改行・+81 の違いを消す)
//! - 氏名: 全角/半角をそろえ (NFKC)、空白と改行を除き、英字は小文字にして比べる
//! - ステータス: シートの選択肢 9 個のどれかに一致するものだけ
//!
//! 値そのものはログ・保留の理由に入れない (個人情報)。保留は行番号・項目・理由だけを持つ。

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime};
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

    fn text(&self) -> String {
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
// 列の対応
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Field {
    Received,
    Name,
    Phone,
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
            Field::Phone => "電話番号",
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
}

/// タブの列の対応。列番号は 0 始まり
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// 見出しの行 (0 始まり)
    pub header_row: usize,
    pub cols: HashMap<Field, usize>,
    /// 見出しの行の幅 (ID の列を足す位置の目安)
    pub header_width: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    /// 見出しの行が見つからない (氏名・電話番号・ステータスが同じ行に無い)
    NoHeader,
    /// 必要な見出しが無い
    Missing(&'static str),
    /// 同じ見出しが 2 か所以上ある (どちらを読むか決められない)
    Duplicate(&'static str),
}

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LayoutError::NoHeader => write!(
                f,
                "見出しの行（氏名・電話番号・ステータス）が見つかりません"
            ),
            LayoutError::Missing(h) => write!(f, "見出し「{h}」がありません"),
            LayoutError::Duplicate(h) => write!(f, "見出し「{h}」が2か所以上あります"),
        }
    }
}

fn norm_header(s: &str) -> String {
    s.nfkc().filter(|c| !c.is_whitespace()).collect()
}

/// 見出しの行と列を探す。
///
/// 採用管理表のひな形では、選考の段階 (一次面接・二次面接・内定・入社) の見出しはチェックの列にあり、
/// 日付はその右の見出しの空いた列、時間はさらに右の「時間」の列にある。チェックの列は日付から数式で作られる。
/// 段階の見出しの右が空いていなければ、見出しの列そのものを日付の列とみなす。
pub fn detect_layout(grid: &[Vec<Cell>]) -> Result<Layout, LayoutError> {
    let header_row = (0..grid.len().min(MAX_HEADER_SCAN))
        .find(|&r| {
            let h: Vec<String> = grid[r].iter().map(|c| norm_header(&c.text())).collect();
            ["氏名", "電話番号", "ステータス"]
                .iter()
                .all(|k| h.iter().any(|x| x == k))
        })
        .ok_or(LayoutError::NoHeader)?;
    let headers: Vec<String> = grid[header_row]
        .iter()
        .map(|c| norm_header(&c.text()))
        .collect();
    let find = |name: &'static str| -> Result<Option<usize>, LayoutError> {
        let hits: Vec<usize> = headers
            .iter()
            .enumerate()
            .filter(|(_, h)| h.as_str() == norm_header(name))
            .map(|(i, _)| i)
            .collect();
        match hits.len() {
            0 => Ok(None),
            1 => Ok(Some(hits[0])),
            _ => Err(LayoutError::Duplicate(name)),
        }
    };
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
        (headers.get(date + 1).map(String::as_str) == Some("時間")).then_some(date + 1)
    };

    let mut cols = HashMap::new();
    for (field, name) in [
        (Field::Received, "応募受付日"),
        (Field::Name, "氏名"),
        (Field::Phone, "電話番号"),
        (Field::Status, "ステータス"),
    ] {
        cols.insert(field, find(name)?.ok_or(LayoutError::Missing(name))?);
    }
    for (field, time_field, name) in [
        (Field::Interview1, Some(Field::Interview1Time), "一次面接"),
        (Field::Interview2, Some(Field::Interview2Time), "二次面接"),
        (Field::Offer, None, "内定"),
        (Field::Join, None, "入社"),
    ] {
        if let Some(label) = find(name)? {
            let d = date_col(label);
            cols.insert(field, d);
            if let (Some(tf), Some(t)) = (time_field, time_col(d)) {
                cols.insert(tf, t);
            }
        }
    }
    if let Some(i) = find(ID_HEADER)? {
        cols.insert(Field::ApplicantId, i);
    }
    Ok(Layout {
        header_row,
        cols,
        header_width: headers.len(),
    })
}

// ---------------------------------------------------------------------------
// 値の読み替え
// ---------------------------------------------------------------------------

/// シートのステータス (データの入力規則の 9 択)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetStatus {
    Contacted,
    WaitingContact,
    Selecting,
    WaitingAcceptance,
    Hired,
    Rejected,
    Declined,
    InterviewDeclined,
    OutOfPersona,
}

impl SheetStatus {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match norm_header(s).as_str() {
            "連絡済" | "連絡済み" => SheetStatus::Contacted,
            "応募者連絡待ち" => SheetStatus::WaitingContact,
            "選考中" => SheetStatus::Selecting,
            "採用承諾待ち" | "内定承諾待ち" => SheetStatus::WaitingAcceptance,
            "採用" => SheetStatus::Hired,
            "不採用" => SheetStatus::Rejected,
            "辞退" => SheetStatus::Declined,
            "面接辞退" => SheetStatus::InterviewDeclined,
            "ペルソナ外" => SheetStatus::OutOfPersona,
            _ => return None,
        })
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
    (2000..=2100).contains(&chrono::Datelike::year(&d))
}

/// 日付のマスを読む。空なら `Ok(None)`
pub fn parse_date(cell: &Cell) -> Result<Option<NaiveDate>, &'static str> {
    match cell {
        Cell::Empty => Ok(None),
        Cell::Bool(_) => Err("日付の欄にチェックが入っています"),
        Cell::Number(n) => {
            let d = serial_epoch() + Duration::days(n.floor() as i64);
            if plausible(d) {
                Ok(Some(d))
            } else {
                Err("日付として読めない数です")
            }
        }
        Cell::Text(s) => parse_date_text(s).map(Some),
    }
}

// 「2026/4/10」「2026-04-10」「2026.4.10」「2026年4月10日」、後ろに曜日・時刻があってもよい
static DATE_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(\d{4})\s*[/\-.年]\s*(\d{1,2})\s*[/\-.月]\s*(\d{1,2})\s*日?")
        .expect("valid regex")
});
// 「10:30」「10時」「10時30分」
static TIME_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(\d{1,2})(?::(\d{2})|時(?:(\d{1,2})分?)?)$").expect("valid regex")
});

fn parse_date_text(s: &str) -> Result<NaiveDate, &'static str> {
    let t: String = s.nfkc().collect::<String>().trim().to_string();
    let Some(c) = DATE_RE.captures(&t) else {
        return Err("日付として読めない文字です（年・月・日がそろっていません）");
    };
    let num = |i: usize| c[i].parse::<u32>().ok();
    match (num(1), num(2), num(3)) {
        (Some(y), Some(m), Some(d)) => NaiveDate::from_ymd_opt(y as i32, m, d)
            .filter(|d| plausible(*d))
            .ok_or("存在しない日付です"),
        _ => Err("日付として読めない文字です"),
    }
}

/// 時刻のマスを読む。空なら `Ok(None)`
pub fn parse_time(cell: &Cell) -> Result<Option<NaiveTime>, &'static str> {
    match cell {
        Cell::Empty => Ok(None),
        Cell::Bool(_) => Err("時間の欄にチェックが入っています"),
        Cell::Number(n) => {
            let frac = n.fract().abs();
            let mins = (frac * 24.0 * 60.0).round() as u32;
            if mins >= 24 * 60 {
                return Err("時刻として読めない数です");
            }
            Ok(NaiveTime::from_hms_opt(mins / 60, mins % 60, 0))
        }
        Cell::Text(s) => {
            let t: String = s.nfkc().filter(|c| !c.is_whitespace()).collect();
            let Some(c) = TIME_RE.captures(&t) else {
                return Err("時刻として読めない文字です");
            };
            let h: u32 = c[1].parse().map_err(|_| "時刻として読めない文字です")?;
            let m: u32 = c
                .get(2)
                .or_else(|| c.get(3))
                .map(|m| m.as_str().parse().unwrap_or(99))
                .unwrap_or(0);
            NaiveTime::from_hms_opt(h, m, 0)
                .map(Some)
                .ok_or("存在しない時刻です")
        }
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

/// 見出しより下の、氏名の入った行を読み替える
pub fn read_rows(tab: &str, grid: &[Vec<Cell>], layout: &Layout) -> Vec<SheetRow> {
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
        let name = get(row, Field::Name);
        let Some(name_key) = name_key(&name.text()) else {
            continue;
        };
        let mut holds = Vec::new();
        let date = |f: Field, holds: &mut Vec<Hold>| match parse_date(&get(row, f)) {
            Ok(d) => d,
            Err(reason) => {
                holds.push(Hold { field: f, reason });
                None
            }
        };
        let received = date(Field::Received, &mut holds);
        let offer = date(Field::Offer, &mut holds);
        let join = date(Field::Join, &mut holds);
        let at = |df: Field, tf: Field, holds: &mut Vec<Hold>| -> Option<NaiveDateTime> {
            let d = date(df, holds)?;
            match parse_time(&get(row, tf)) {
                Ok(t) => Some(d.and_time(t.unwrap_or(NaiveTime::MIN))),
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
                        reason: "ステータスが決まった選択肢のどれでもありません",
                    });
                }
                s
            }
        };
        out.push(SheetRow {
            tab: tab.to_string(),
            row_number: idx + 1,
            applicant_id: applicant_id(&get(row, Field::ApplicantId)),
            name_key: Some(name_key),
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
