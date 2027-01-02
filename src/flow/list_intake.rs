//! リストの受け取りと配る案 (5-6、D07)。
//!
//! 今オーナーが集めている範囲のリスト (会社名・所在地・電話番号・求人の有無) を受け取り、
//! HubSpot の会社・取引との重なりを外して、配る案 (FS / BPO) と取り込み用の CSV まで作る。
//!
//! - **読むだけ**。HubSpot にも人にも何も書かない・送らない。CSV を作るまで (取り込みはオーナー)。
//! - 重なりは [`classify`] に HubSpot 側の記録 ([`ExistingEntry`]) を渡して判定する。
//!   HubSpot の会社・取引は、人が「HubSpot と照らす」を押したときだけ裏で全部読む ([`hubspot`])。
//!   読み切れなければ照らしていないのと同じに扱い、**新しいとは判定しない** (D60)。
//! - 受け取った中身はログに出さない (出すのは大きさ・行数・件数だけ)。
//!
//! 重なりは 3 つ:
//! - 新しい (`new`): 社名の正規化も電話番号の下 9 桁も一致しない
//! - HubSpot にある (`existing`): 法人番号と支店・拠点の名前が HubSpot の取引と同じか、同じ記録に、社名の正規化と電話番号の下 9 桁の
//!   両方が一致する
//! - 判断が要る (`needs_review`): 片方だけ一致・法人番号は同じだが拠点の名前が違う・同じリストの中の重なり・番号なし・照らしていない
//!
//! 判定の決まり (仮。`list_intake.rs` の定数と [`AssignConfig`] で変える):
//! - 社名の正規化: NFKC → 小文字 → 異体字をそろえる → 法人格を先頭・末尾から外す → 支店名などを末尾から外す
//!   (外した後にもう一度法人格を外す) → 空白と区切りを消す
//! - 法人番号: 13 桁のものだけ比べる。HubSpot の取引の全部には入っていないので、一致しなくても「無い」とは決めない
//! - 電話番号: 数字だけにして下 9 桁 (応募の電話番号の照らしと同じ。9 桁に満たなければ比較しない)
//! - 正規化した社名が前方一致するだけ (長さが [`MIN_PREFIX_LEN`] 以上。長い方が支店名で終わっていれば 2 文字以上)
//!   のときは、社名の一致とは見なさない
//!   (必ず「判断が要る」に落とす。支店名・表記の違いで「新しい」と誤るのを避けるため)
//! - 支店・営業所・店の名前で終わる社名どうしは、その名前を除いた社名が同じか、先頭の [`MIN_PREFIX_LEN`] 文字が
//!   同じなら「判断が要る」にする (支店どうしを「新しい」にしないため)

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

use crate::consulting_sync::deals::norm_houjin;

pub mod hubspot;

// ---------------------------------------------------------------------------
// 上限 (仮。環境変数で変える)
// ---------------------------------------------------------------------------

/// 受け取るファイルの大きさの上限 (30 MB、D60)。
pub const DEFAULT_MAX_BYTES: u32 = 30 * 1024 * 1024;
/// 口の全体の上限 (ファイル + 確かめ用の JSON + 区切りの分)。`lib.rs` のルートに張る。
pub const BODY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// 受け取る行数の上限 (仮の既定。50,000 行)。
pub const DEFAULT_MAX_ROWS: u32 = 50_000;

/// 上限。超えたら読まずに知らせる。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct IntakeLimits {
    /// ファイルの大きさ (バイト)
    pub max_bytes: u32,
    /// データ行の数 (見出しの行と空の行は数えない)
    pub max_rows: u32,
}

impl Default for IntakeLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            max_rows: DEFAULT_MAX_ROWS,
        }
    }
}

impl IntakeLimits {
    /// 環境変数 `FLOW_LIST_INTAKE_MAX_BYTES` / `FLOW_LIST_INTAKE_MAX_ROWS` の値から作る。
    /// 読めない・0 の値は既定のまま (設定の誤りで全部拒まないため)。
    pub fn from_env_values(max_bytes: Option<&str>, max_rows: Option<&str>) -> Self {
        let mut limits = Self::default();
        if let Some(v) = max_bytes.and_then(|s| s.trim().parse::<u32>().ok()) {
            if v > 0 {
                limits.max_bytes = v;
            }
        }
        if let Some(v) = max_rows.and_then(|s| s.trim().parse::<u32>().ok()) {
            if v > 0 {
                limits.max_rows = v;
            }
        }
        limits
    }

    /// 実際の環境変数から読む。
    pub fn from_env() -> Self {
        Self::from_env_values(
            std::env::var("FLOW_LIST_INTAKE_MAX_BYTES").ok().as_deref(),
            std::env::var("FLOW_LIST_INTAKE_MAX_ROWS").ok().as_deref(),
        )
    }

    fn max_bytes_u64(&self) -> u64 {
        u64::from(self.max_bytes)
    }
}

/// 受け取れなかった理由。**中身を文にしない** (受け取った値をログや画面に出さないため)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeError {
    /// 大きさの上限を超えた (読まずに返す)
    TooLarge { size: u64, limit: u64 },
    /// 行数の上限を超えた (上限の行までしか読んでいない)
    TooManyRows { limit: u32 },
    /// 空 (0 バイト)
    Empty,
    /// 社名の列が見つからない (見出しの無いファイルでは 1 行目が中身なので、列の数だけを出す)
    NoNameColumn { columns: usize },
    /// 元のファイルの行数と、読めた行・読めない行・空の行の合計が合わない (黙って行を落とさないため)
    Unreadable,
    /// ファイルを読めなかった
    Io,
}

impl IntakeError {
    /// 機械向けの種類 (HTTP の応答に入れる)。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::TooLarge { .. } | Self::TooManyRows { .. } => "too_large",
            Self::Empty => "empty",
            Self::NoNameColumn { .. } => "no_name_column",
            Self::Unreadable => "unreadable",
            Self::Io => "io",
        }
    }

    /// 人に見せる文。
    pub fn message(&self) -> String {
        match self {
            Self::TooLarge { size, limit } => format!(
                "ファイルが大きすぎます（{} バイト。上限は {} バイト）。読まずに止めました。ファイルを分けてください。",
                size, limit
            ),
            Self::TooManyRows { limit } => format!(
                "行数が多すぎます（上限は {} 行）。上限までしか読んでいません。ファイルを分けてください。",
                limit
            ),
            Self::Empty => "ファイルが空です。".to_string(),
            Self::NoNameColumn { columns } => format!(
                "会社名の列が見つかりません（1 行目は {columns} 列でした）。1 行目に見出しを置き、「会社名」「企業名」「社名」「company」のいずれかの列を入れてください。"
            ),
            Self::Unreadable => "ファイルを読めませんでした（元の行数と、読めた行の数が合いません）。ファイルを直してからやり直してください。".to_string(),
            Self::Io => "ファイルを読み取れませんでした。".to_string(),
        }
    }
}

/// 大きさの上限を先に確かめる (読む前に呼ぶ)。
pub fn check_size(size: u64, limits: &IntakeLimits) -> Result<(), IntakeError> {
    if size == 0 {
        return Err(IntakeError::Empty);
    }
    if size > limits.max_bytes_u64() {
        return Err(IntakeError::TooLarge {
            size,
            limit: limits.max_bytes_u64(),
        });
    }
    Ok(())
}

/// 上限までしか読まない (上限を 1 バイトでも超えたら、その場で止めて知らせる)。
pub fn read_limited<R: Read>(mut reader: R, limits: &IntakeLimits) -> Result<Vec<u8>, IntakeError> {
    let cap = limits.max_bytes_u64();
    let mut out: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|_| IntakeError::Io)?;
        if n == 0 {
            break;
        }
        let size = out.len() as u64 + n as u64;
        if size > cap {
            return Err(IntakeError::TooLarge { size, limit: cap });
        }
        out.extend_from_slice(&chunk[..n]);
    }
    if out.is_empty() {
        return Err(IntakeError::Empty);
    }
    Ok(out)
}

/// 置かれたファイルを読む。大きさを見てから読む (超えていたら開かない)。
pub fn read_file_limited(path: &Path, limits: &IntakeLimits) -> Result<Vec<u8>, IntakeError> {
    let meta = std::fs::metadata(path).map_err(|_| IntakeError::Io)?;
    check_size(meta.len(), limits)?;
    let file = std::fs::File::open(path).map_err(|_| IntakeError::Io)?;
    read_limited(file, limits)
}

// ---------------------------------------------------------------------------
// 受け取った行
// ---------------------------------------------------------------------------

/// 受け取ったリストの 1 行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ReceivedRow {
    /// データ行の番号 (見出しの次の行を 1 とする。空の行は数えない)
    pub row_no: u32,
    pub company_name: String,
    pub address: String,
    /// 受け取ったままの電話番号 (表示用。比較は [`phone_tail9`] で行う)
    pub phone: String,
    /// 受け取ったままの法人番号 (列が無ければ空)
    #[serde(default)]
    pub houjin: String,
    /// 求人の有無 (読めなければ null)
    pub has_job: Option<bool>,
    /// 業種 (列が無ければ空)。配る基準を設定したときだけ使う
    #[serde(default)]
    pub industry: String,
    /// 従業員数 (読めなければ null)。配る基準を設定したときだけ使う
    #[serde(default)]
    pub employees: Option<u32>,
    /// 人が「新しい」と決めた (「判断が要る」行の一覧を読み込み直したとき)
    #[serde(default)]
    pub decided_new: bool,
}

/// 読めた範囲。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedList {
    /// 検出した文字コード (UTF-8 / Shift-JIS など)
    pub encoding: &'static str,
    /// 読めた行
    pub rows: Vec<ReceivedRow>,
    /// 社名が空で読まなかった行の行番号
    pub skipped_rows: Vec<u32>,
    /// 列の数が見出しと合わず、読まなかった行 (元のファイルの行番号。見出しを 1 行目と数える)
    pub unreadable_lines: Vec<u32>,
    /// 引用符が閉じていないため、引用符を文字として読んだ行 (同じ数え方)
    pub loose_quote_lines: Vec<u32>,
}

// 見出しの別名 (仮。NFKC・小文字・空白と下線の除去をして比べる)
const NAME_HEADERS: &[&str] = &[
    "会社名",
    "企業名",
    "法人名",
    "社名",
    "企業名かな",
    "company",
    "companyname",
    "name",
];
const ADDRESS_HEADERS: &[&str] = &[
    "所在地",
    "住所",
    "本社所在地",
    "本社住所",
    "市区町村",
    "address",
    "location",
];
const PHONE_HEADERS: &[&str] = &[
    "電話番号",
    "電話",
    "代表電話番号",
    "代表電話",
    "tel",
    "phone",
    "telephone",
];
const HOUJIN_HEADERS: &[&str] = &[
    "法人番号",
    "法人番号(13桁)",
    "corporatenumber",
    "houjin",
    "houjinbangou",
];
const JOB_HEADERS: &[&str] = &[
    "求人",
    "求人有無",
    "求人の有無",
    "求人あり",
    "掲載求人",
    "hasjob",
    "job",
];

const DECISION_HEADERS: &[&str] = &["判断"];
const INDUSTRY_HEADERS: &[&str] = &["業種", "業種大分類", "業界", "industry"];
const EMPLOYEE_HEADERS: &[&str] = &[
    "従業員数",
    "従業員",
    "社員数",
    "企業全体人数",
    "企業全体人数(従業員数)",
    "employees",
];

/// 見出しを比べる形にする (NFKC → 小文字 → 頭の「会社_」を外す → 空白と下線を消す)。
///
/// 「会社_」は HubSpot に取り込む形のファイルの見出し (`会社_会社名`・`会社_電話番号`・`会社_住所`)。
fn header_key(raw: &str) -> String {
    let folded = raw.nfkc().collect::<String>().to_lowercase();
    let folded = folded.trim();
    folded
        .strip_prefix("会社_")
        .unwrap_or(folded)
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '　')
        .collect()
}

fn find_column(headers: &[String], aliases: &[&str]) -> Option<usize> {
    let keys: Vec<String> = headers.iter().map(|h| header_key(h)).collect();
    aliases
        .iter()
        .find_map(|alias| keys.iter().position(|k| k == alias))
}

/// 1 件分の値。
struct Record {
    cells: Vec<String>,
    /// 使った行の数 (正しく閉じた引用符の中の改行があれば 2 以上)
    lines: usize,
    /// 引用符が閉じていないので、引用符を文字として読んだ
    loose_quote: bool,
}

/// 改行 (`\r\n`・`\n`・`\r`) で行に分ける。末尾の改行の後ろは行に数えない。
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(i) = rest.find(['\n', '\r']) else {
            lines.push(rest);
            break;
        };
        lines.push(&rest[..i]);
        let width = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
        rest = &rest[i + width..];
    }
    lines
}

/// `lines` の先頭から 1 件を読む。引用符が正しく閉じていなければ `None`。
///
/// 正しく閉じている = 閉じる引用符のすぐ後ろが、区切りか行の終わり。
/// 引用符の中で行が変わっていて、変わる前の行だけで列の数が足りているときは、
/// 閉じ忘れの引用符が後ろの行の引用符とつながったものとみなす (`columns` は見出しの列の数)。
fn read_quoted(lines: &[&str], delimiter: char, columns: Option<usize>) -> Option<Record> {
    let mut cells: Vec<String> = Vec::new();
    let mut at = 0;
    let mut rest = *lines.first()?;
    loop {
        let Some(mut inner) = rest.strip_prefix('"') else {
            match rest.split_once(delimiter) {
                Some((value, next)) => {
                    cells.push(value.to_string());
                    rest = next;
                    continue;
                }
                None => {
                    cells.push(rest.to_string());
                    break;
                }
            }
        };
        let first = at;
        let mut value = String::new();
        let after = loop {
            match inner.find('"') {
                Some(i) => {
                    value.push_str(&inner[..i]);
                    let next = &inner[i + 1..];
                    match next.strip_prefix('"') {
                        Some(more) => {
                            value.push('"');
                            inner = more;
                        }
                        None => break next,
                    }
                }
                None => {
                    value.push_str(inner);
                    if let Some(columns) = columns.filter(|_| at == first) {
                        let left = columns.saturating_sub(cells.len() + 1);
                        if left > 0 && value.matches(delimiter).count() >= left {
                            return None;
                        }
                    }
                    at += 1;
                    value.push('\n');
                    inner = *lines.get(at)?;
                }
            }
        };
        cells.push(value);
        let after = if after.trim().is_empty() && !after.contains(delimiter) {
            ""
        } else {
            after
        };
        if after.is_empty() {
            break;
        }
        rest = after.strip_prefix(delimiter)?;
    }
    Some(Record {
        cells,
        lines: at + 1,
        loose_quote: false,
    })
}

/// 1 件を読む。引用符が閉じていなければ、その行だけ引用符を文字として読み直す
/// (次の行からは、また普通に読む)。
fn read_record(lines: &[&str], delimiter: char, columns: Option<usize>) -> Record {
    read_quoted(lines, delimiter, columns).unwrap_or_else(|| Record {
        cells: lines[0]
            .split(delimiter)
            // 端に残った引用符は値ではないので外す (社名を比べられるように)
            .map(|c| c.trim().trim_matches('"').to_string())
            .collect(),
        lines: 1,
        loose_quote: true,
    })
}

fn cell(record: &[String], index: Option<usize>) -> String {
    index
        .and_then(|i| record.get(i))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// 番号の欄。こちらが付けた先頭の `'` ([`csv_number`]) は外す。
fn number_cell(record: &[String], index: Option<usize>) -> String {
    cell(record, index).trim_start_matches('\'').to_string()
}

/// 求人の有無を読む。読めない値は null (推測で埋めない)。
pub fn parse_has_job(raw: &str) -> Option<bool> {
    match header_key(raw).as_str() {
        "" => None,
        "あり" | "有" | "有り" | "yes" | "true" | "1" | "○" | "◯" | "掲載中" | "掲載あり" => {
            Some(true)
        }
        "なし" | "無し" | "無" | "no" | "false" | "0" | "×" | "掲載なし" => Some(false),
        _ => None,
    }
}

/// 従業員数を読む (`1,200名`・`300人`)。幅のある書き方 (`100〜300名`) や読めない値は null
pub fn parse_employees(raw: &str) -> Option<u32> {
    let folded: String = raw.nfkc().filter(|c| !c.is_whitespace()).collect();
    folded
        .trim_end_matches(['名', '人'])
        .replace(',', "")
        .parse()
        .ok()
}

/// 受け取ったバイト列を読む。上限を超えたら読まずに知らせる。
///
/// - 大きさ: 読む前に [`check_size`] で確かめる
/// - 行数: 上限の行までしか読まない (もう 1 行あれば `TooManyRows`)
/// - 引用符が閉じないまま行が変わったら、その行は引用符を文字として読む
/// - 列の数が見出しと合わない行は読まずに、行番号を出す
/// - 元のファイルの行数と、読めた行・読めない行・空の行の合計が合わなければ、ファイルごと読まない
/// - 文字コード: 媒体分析と同じ検出 (UTF-8 / UTF-16 / Shift-JIS)
pub fn parse_received(bytes: &[u8], limits: &IntakeLimits) -> Result<ParsedList, IntakeError> {
    check_size(bytes.len() as u64, limits)?;
    let (decoded, encoding) = crate::handlers::survey::upload::decode_csv_bytes(bytes);

    let text = std::str::from_utf8(&decoded).map_err(|_| IntakeError::Unreadable)?;
    let lines = split_lines(text);
    let first_line = lines.first().copied().unwrap_or_default();
    let delimiter = if first_line.matches('\t').count() > first_line.matches(',').count() {
        '\t'
    } else {
        ','
    };
    if lines.is_empty() {
        return Err(IntakeError::Empty);
    }
    let head = read_record(&lines, delimiter, None);
    let headers: Vec<String> = head.cells.iter().map(|s| s.trim().to_string()).collect();
    let name_idx =
        find_column(&headers, NAME_HEADERS).ok_or_else(|| IntakeError::NoNameColumn {
            columns: headers.len(),
        })?;
    let address_idx = find_column(&headers, ADDRESS_HEADERS);
    let phone_idx = find_column(&headers, PHONE_HEADERS);
    let houjin_idx = find_column(&headers, HOUJIN_HEADERS);
    let job_idx = find_column(&headers, JOB_HEADERS);
    let industry_idx = find_column(&headers, INDUSTRY_HEADERS);
    let employees_idx = find_column(&headers, EMPLOYEE_HEADERS);
    let decision_idx = find_column(&headers, DECISION_HEADERS);

    let mut rows = Vec::new();
    let mut skipped_rows = Vec::new();
    let mut unreadable_lines = Vec::new();
    let mut loose_quote_lines = Vec::new();
    let mut row_no: u32 = 0;
    let mut data_rows: u32 = 0;
    // 行の数の照らし合わせ (見出し・読めた行・読めない行・空の行)
    let mut counted = head.lines;
    let mut at = head.lines;
    while at < lines.len() {
        let line_no = at as u32 + 1;
        let mut record = read_record(&lines[at..], delimiter, Some(headers.len()));
        at += record.lines;
        // 何も書かれていない行・区切りだけの行は数えない
        if record.cells.iter().all(|c| c.trim().is_empty()) {
            counted += record.lines;
            if record.cells.len() > 1 {
                row_no += 1;
            }
            continue;
        }
        row_no += 1;
        data_rows += 1;
        if data_rows > limits.max_rows {
            return Err(IntakeError::TooManyRows {
                limit: limits.max_rows,
            });
        }
        // 末尾の余りが空なら、見出しの列の数にそろえる
        while record.cells.len() > headers.len()
            && record.cells.last().is_some_and(|c| c.trim().is_empty())
        {
            record.cells.pop();
        }
        if record.cells.len() != headers.len() {
            counted += record.lines;
            unreadable_lines.push(line_no);
            continue;
        }
        if record.loose_quote {
            loose_quote_lines.push(line_no);
        }
        let used = record.lines;
        let record = record.cells;
        let company_name = cell(&record, Some(name_idx));
        if company_name.is_empty() {
            counted += used;
            skipped_rows.push(row_no);
            continue;
        }
        counted += used;
        rows.push(ReceivedRow {
            row_no,
            company_name,
            address: cell(&record, address_idx),
            phone: number_cell(&record, phone_idx),
            houjin: number_cell(&record, houjin_idx),
            has_job: parse_has_job(&cell(&record, job_idx)),
            industry: cell(&record, industry_idx),
            employees: parse_employees(&cell(&record, employees_idx)),
            decided_new: cell(&record, decision_idx)
                .nfkc()
                .collect::<String>()
                .trim()
                == "新しい",
        });
    }
    if counted != lines.len() {
        return Err(IntakeError::Unreadable);
    }
    Ok(ParsedList {
        encoding,
        rows,
        skipped_rows,
        unreadable_lines,
        loose_quote_lines,
    })
}

// ---------------------------------------------------------------------------
// 社名の正規化と電話番号の下 9 桁
// ---------------------------------------------------------------------------

/// 法人格 (NFKC・小文字にした形)。先頭と末尾の両方で外す。長いものを先に置く
/// (「医療法人」を先に外すと「社団」が残るため)。
const CORPORATE_FORMS: &[&str] = &[
    "株式会社",
    "有限会社",
    "合同会社",
    "合資会社",
    "合名会社",
    "相互会社",
    "一般社団法人",
    "一般財団法人",
    "公益社団法人",
    "公益財団法人",
    "社会医療法人社団",
    "社会医療法人財団",
    "社会医療法人",
    "医療法人社団",
    "医療法人財団",
    "医療法人",
    "社会福祉法人",
    "準学校法人",
    "学校法人",
    "宗教法人",
    "認定特定非営利活動法人",
    "特定非営利活動法人",
    "認定npo法人",
    "npo法人",
    "地方独立行政法人",
    "独立行政法人",
    "国立大学法人",
    "農事組合法人",
    "事業協同組合",
    "協同組合",
    "企業組合",
    "社会保険労務士法人",
    "司法書士法人",
    "行政書士法人",
    "税理士法人",
    "弁護士法人",
    "弁理士法人",
    "監査法人",
    "(一社)",
    "(一財)",
    "(公社)",
    "(公財)",
    "(医)",
    "(福)",
    "(学)",
    "(宗)",
    "(社)",
    "(財)",
    "(協)",
    "(株)",
    "(有)",
    "(合)",
    "(同)",
    "(資)",
    "(名)",
];

/// 支店名などの後ろ (NFKC・小文字にした形)。末尾から外す。
const BRANCH_SUFFIXES: &[&str] = &[
    "支店",
    "支社",
    "営業所",
    "出張所",
    "工場",
    "店舗",
    "オフィス",
    "本店",
    "本社",
];

/// 支店どうしを比べるときだけ見る、店の名前の後ろ (社名の一部のことがあるので、社名の正規化では外さない)。
const STORE_SUFFIXES: &[&str] = &["事業所", "店"];
/// 「店」で終わっても、店の名前ではなく社名の一部のもの。
const NOT_STORE: &[&str] = &[
    "商店",
    "書店",
    "酒店",
    "工務店",
    "薬店",
    "代理店",
    "販売店",
    "喫茶店",
    "飲食店",
    "専門店",
    "百貨店",
    "量販店",
    "茶店",
    "米店",
    "花店",
    "菓子店",
    "家具店",
    "電器店",
    "時計店",
    "精肉店",
    "鮮魚店",
    "青果店",
    "洋品店",
    "呉服店",
    "料理店",
    "取扱店",
    "売店",
    "加盟店",
];

/// 旧字・異体字 → よく使う字。同じ会社が 2 通りに書かれるものだけ。
const VARIANT_CHARS: &[(char, char)] = &[
    ('髙', '高'),
    ('﨑', '崎'),
    ('嵜', '崎'),
    ('濵', '浜'),
    ('濱', '浜'),
    ('邉', '辺'),
    ('邊', '辺'),
    ('齋', '斉'),
    ('齊', '斉'),
    ('斎', '斉'),
    ('澤', '沢'),
    ('櫻', '桜'),
    ('廣', '広'),
    ('國', '国'),
    ('德', '徳'),
    ('𠮷', '吉'),
    ('眞', '真'),
    ('榮', '栄'),
    ('瀧', '滝'),
    ('藏', '蔵'),
    ('惠', '恵'),
    ('壽', '寿'),
    ('圓', '円'),
    ('龍', '竜'),
    ('嶋', '島'),
    ('嶌', '島'),
    ('冨', '富'),
    ('條', '条'),
    ('應', '応'),
    ('會', '会'),
    ('學', '学'),
    ('鐵', '鉄'),
    ('來', '来'),
    ('禮', '礼'),
    ('澁', '渋'),
    ('淺', '浅'),
    ('豐', '豊'),
    ('曾', '曽'),
    ('彌', '弥'),
    ('靜', '静'),
    ('圖', '図'),
    ('萬', '万'),
    ('與', '与'),
    ('寶', '宝'),
    ('臺', '台'),
    ('ヶ', 'ケ'),
];

/// 空白や区切り (社名の比較では無視する)。長音「ー」は社名の一部なので区切りにしない。
pub(super) fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '　' | '・'
                | '／'
                | '/'
                | '-'
                | '－'
                | '‐'
                | '–'
                | '、'
                | ','
                | '.'
                | '．'
                | '「'
                | '」'
                | '"'
        )
}

/// 末尾の地名 (支店名の前の地名を外すためのもの。仮)。
const PREFECTURES: &[&str] = &[
    "北海道",
    "青森",
    "岩手",
    "宮城",
    "秋田",
    "山形",
    "福島",
    "茨城",
    "栃木",
    "群馬",
    "埼玉",
    "千葉",
    "東京",
    "神奈川",
    "新潟",
    "富山",
    "石川",
    "福井",
    "山梨",
    "長野",
    "岐阜",
    "静岡",
    "愛知",
    "三重",
    "滋賀",
    "京都",
    "大阪",
    "兵庫",
    "奈良",
    "和歌山",
    "鳥取",
    "島根",
    "岡山",
    "広島",
    "山口",
    "徳島",
    "香川",
    "愛媛",
    "高知",
    "福岡",
    "佐賀",
    "長崎",
    "熊本",
    "大分",
    "宮崎",
    "鹿児島",
    "沖縄",
];

fn strip_corporate_forms(s: &str) -> &str {
    let mut cur = s.trim();
    for _ in 0..4 {
        let before = cur;
        for form in CORPORATE_FORMS {
            if let Some(rest) = cur.strip_prefix(form) {
                cur = rest.trim();
            }
            if let Some(rest) = cur.strip_suffix(form) {
                cur = rest.trim();
            }
        }
        if cur == before {
            break;
        }
    }
    cur
}

/// 末尾の支店名を外す。
///
/// 1. 空白・区切りで分けた最後の語が支店名なら、その語ごと外す (`サンプル測量 東京支店`)
/// 2. 語の中にあっても、末尾が支店名なら、その語と直前の都道府県名を外す (`サンプル測量東京支店`)
fn strip_branch(s: &str) -> &str {
    let mut cur = s.trim();
    for _ in 0..3 {
        let before = cur;
        // 1. 最後の語が支店名
        let last_start = cur
            .char_indices()
            .rev()
            .find(|(i, c)| is_separator(*c) && *i + c.len_utf8() < cur.len())
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        let (head, last) = cur.split_at(last_start);
        if last_start > 0 && BRANCH_SUFFIXES.iter().any(|b| last.ends_with(b)) {
            cur = head.trim();
        } else if BRANCH_SUFFIXES.iter().any(|b| cur.ends_with(b)) {
            // 2. 語の中の支店名。都道府県名 (都・府・県付きも) が直前にあれば一緒に外す
            let mut base = cur;
            for b in BRANCH_SUFFIXES {
                if let Some(rest) = base.strip_suffix(b) {
                    base = rest;
                    break;
                }
            }
            let base = base.trim();
            let mut trimmed = base;
            for pref in PREFECTURES {
                for suffix in ["都", "府", "県"] {
                    let with = format!("{pref}{suffix}");
                    if let Some(rest) = base.strip_suffix(&with) {
                        trimmed = rest;
                    }
                }
                if let Some(rest) = base.strip_suffix(pref) {
                    trimmed = rest;
                }
            }
            cur = trimmed.trim();
        }
        if cur == before || cur.is_empty() {
            break;
        }
    }
    cur
}

/// 社名を比べる形。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct NameKey {
    name: String,
    /// 支店名を外した (「大和横浜支店」→「大和横浜」のように、地名が残ることがある)。店の名前で終わるときも真
    branch: bool,
}

/// 地名 (市区町村の名前。「横浜市」は「横浜」も)。支店の名前の頭の地名を外すためのもの。
fn places() -> &'static HashSet<String> {
    static PLACES: OnceLock<HashSet<String>> = OnceLock::new();
    PLACES.get_or_init(|| {
        let mut out: HashSet<String> = HashSet::new();
        for pref in PREFECTURES {
            out.insert((*pref).to_string());
            for suffix in ["都", "府", "県"] {
                out.insert(format!("{pref}{suffix}"));
            }
        }
        for city in crate::geo::city_code::all_city_names() {
            let city = fold_variants(city);
            // 「横浜市鶴見区」は「横浜市」と「鶴見区」に分ける
            let parts = match city.split_once('市') {
                Some((head, ward)) if ward.ends_with('区') => {
                    vec![format!("{head}市"), ward.to_string()]
                }
                _ => vec![city],
            };
            for part in parts {
                let short = part.trim_end_matches(['市', '区', '町', '村']);
                if short.chars().count() >= 2 {
                    out.insert(short.to_string());
                }
                out.insert(part);
            }
        }
        out
    })
}

pub(super) fn fold_variants(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            VARIANT_CHARS
                .iter()
                .find(|(from, _)| *from == c)
                .map_or(c, |(_, to)| *to)
        })
        .collect()
}

impl NameKey {
    /// 支店の名前を除いた社名。支店名で終わらない社名は `None`。
    ///
    /// 社名の中に残った法人格 (「サンプル測量株式会社横浜」) があれば、そこで切る。
    /// 無ければ末尾の地名を外す (2 文字は残す)。
    fn core(&self) -> Option<&str> {
        if !self.branch {
            return None;
        }
        let mut cur = self.name.as_str();
        for suffix in STORE_SUFFIXES {
            cur = cur.strip_suffix(suffix).unwrap_or(cur);
        }
        if let Some(i) = CORPORATE_FORMS
            .iter()
            .filter_map(|form| cur.find(form))
            .filter(|i| *i > 0)
            .min()
        {
            return Some(&cur[..i]);
        }
        for _ in 0..2 {
            let cut = cur
                .char_indices()
                .skip(2)
                .map(|(i, _)| i)
                .find(|i| places().contains(&cur[*i..]));
            match cut {
                Some(i) => cur = &cur[..i],
                None => break,
            }
        }
        (cur.chars().count() >= 2).then_some(cur)
    }

    /// 支店どうしを引く鍵。どれか 1 つが同じなら「支店の名前だけが違う同じ会社」の可能性がある。
    ///
    /// 地名の一覧に無い支店名 (「駅前支店」など) もあるので、先頭の [`MIN_PREFIX_LEN`] 文字が同じものも拾う。
    fn branch_keys(&self) -> Vec<String> {
        let Some(core) = self.core() else {
            return Vec::new();
        };
        let mut keys = vec![format!("core:{core}")];
        let head: String = self.name.chars().take(MIN_PREFIX_LEN).collect();
        if head.chars().count() == MIN_PREFIX_LEN {
            keys.push(format!("head:{head}"));
        }
        keys
    }
}

fn name_key(raw: &str) -> NameKey {
    let folded = fold_variants(&raw.nfkc().collect::<String>().to_lowercase());
    let mut cur = strip_corporate_forms(&folded);
    let mut branch = false;
    // 「大和株式会社 東京支店」は、支店を外した後にもう一度法人格を外す
    for _ in 0..3 {
        let without = strip_branch(cur);
        branch |= without != cur;
        let next = strip_corporate_forms(without);
        if next == cur {
            break;
        }
        cur = next;
    }
    let name: String = cur.chars().filter(|c| !is_separator(*c)).collect();
    let store = STORE_SUFFIXES.iter().any(|s| name.ends_with(s))
        && !NOT_STORE.iter().any(|s| name.ends_with(s));
    NameKey {
        name,
        branch: branch || store,
    }
}

/// 法人格・空白・区切りを除いた全体 (支店の名前は残す)。
fn squash(folded: &str) -> String {
    let mut s = folded.to_string();
    for form in CORPORATE_FORMS {
        s = s.replace(form, "");
    }
    s.chars()
        .filter(|c| !is_separator(*c) && *c != '_')
        .collect()
}

/// 支店・拠点の名前 (法人番号が同じ記録どうしを比べるときだけ使う)。無い・「本社」だけなら `None`。
///
/// 取引名は「(種類)＿会社名＿拠点名」の形が多いので、最後の「＿」の後ろを拠点の名前とみなす。
/// 会社名とつながっていて切り分けられないときは、会社名ごと返す。
pub(super) fn site_name(raw: &str) -> Option<String> {
    let folded = fold_variants(&raw.nfkc().collect::<String>().to_lowercase());
    let parts: Vec<&str> = folded
        .split('_')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let last = *parts.last()?;
    let whole = squash(last);
    let head_office = whole
        .strip_suffix("本社")
        .or_else(|| whole.strip_suffix("本店"));
    if parts.len() > 1 && !CORPORATE_FORMS.iter().any(|f| last.contains(f)) {
        return (head_office != Some("")).then_some(whole);
    }
    let named = match head_office {
        // 「大阪本社」のように地名が付いていれば、拠点の名前
        Some(rest) => rest
            .char_indices()
            .skip(2)
            .any(|(i, _)| places().contains(&rest[i..])),
        None => name_key(last).branch,
    };
    named.then_some(whole)
}

/// 受け取った社名と、1 つの記録の名前 (取引は取引名と会社名の 2 つのことがある) の、拠点が同じか。
fn same_site(row: &str, names: &[&str]) -> bool {
    let full = |raw: &str| {
        squash(&fold_variants(
            &raw.nfkc().collect::<String>().to_lowercase(),
        ))
    };
    let sites: Vec<(&str, String)> = names
        .iter()
        .filter_map(|n| Some((*n, site_name(n)?)))
        .collect();
    match site_name(row) {
        None => sites.is_empty(),
        Some(own) => sites
            .iter()
            .any(|(name, site)| full(row).ends_with(site) && full(name).ends_with(&own)),
    }
}

/// 社名を比べる形にする (法人格・全角半角・空白・異体字・支店名をそろえる)。
///
/// 例: `株式会社サンプル測量 東京支店` → `サンプル測量`
pub fn normalize_company_name(raw: &str) -> String {
    name_key(raw).name
}

/// 電話番号の欄の、最初の番号の数字。国番号の `81` は国内の形 (`0` 始まり) に直す。
///
/// 1 つの欄に番号が 2 つある・内線が付いているときに、数字を全部つなぐと違う番号になるため。
pub(super) fn first_number(raw: &str) -> String {
    let folded: String = raw.nfkc().collect::<String>().to_lowercase();
    let main = ["内線", "ext"]
        .iter()
        .filter_map(|w| folded.find(w))
        .min()
        .map_or(folded.as_str(), |i| &folded[..i]);
    let digits_of = |s: &str| -> String { s.chars().filter(|c| c.is_ascii_digit()).collect() };
    let digits = main
        .split(['/', ',', ';', '、', '・', '\n', '|'])
        .map(digits_of)
        .find(|d| d.len() >= 9)
        .unwrap_or_else(|| digits_of(main));
    let mut digits = match digits.strip_prefix("81") {
        // `+81(0)3…` の 0 は国内の 0 と同じもの
        Some(rest) if digits.len() >= 11 => format!("0{}", rest.trim_start_matches('0')),
        _ => digits,
    };
    // 区切りなしで 2 つ並んでいるときは、最初の番号の桁数で切る
    let len = if ["070", "080", "090", "050", "020"]
        .iter()
        .any(|p| digits.starts_with(p))
    {
        11
    } else {
        10
    };
    if digits.starts_with('0') && digits.len() > 11 {
        digits.truncate(len);
    }
    digits
}

/// 電話番号の数字だけにして下 9 桁にする (全角の数字も見る)。9 桁に満たなければ `None`。
///
/// 応募の電話番号の照らし (`crm::talk_review::zoom::normalize_number`) と同じ決まり。
pub fn phone_tail9(raw: &str) -> Option<String> {
    let digits = first_number(raw);
    (digits.len() >= 9).then(|| digits[digits.len() - 9..].to_string())
}

/// 前方一致を「判断が要る」と見なす最小の長さ (仮)。短い社名の誤一致を避ける。
pub const MIN_PREFIX_LEN: usize = 4;
/// 長い方が支店名で終わっていたときの最小の長さ (「大和」と「大和横浜支店」を見落とさないため)。
const MIN_BRANCH_PREFIX_LEN: usize = 2;

fn min_prefix(longer_is_branch: bool) -> usize {
    if longer_is_branch {
        MIN_BRANCH_PREFIX_LEN
    } else {
        MIN_PREFIX_LEN
    }
}

/// `name` の先頭にあたる短い社名の候補 (長さの下限は、支店名で終わっていたかで変わる)。
fn shorter_prefixes(key: &NameKey) -> impl Iterator<Item = &str> {
    let min = min_prefix(key.branch);
    key.name
        .char_indices()
        .enumerate()
        .filter(move |(n, _)| *n >= min)
        .map(move |(_, (i, _))| &key.name[..i])
}

/// 一致した HubSpot の記録を応答に載せる上限 (仮)。代表番号は多数の記録に一致することがある。
pub const MAX_MATCHED: usize = 20;

// ---------------------------------------------------------------------------
// 重なりの判定
// ---------------------------------------------------------------------------

/// 照らす先の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ExistingKind {
    /// HubSpot の会社 (0-2)
    Company,
    /// HubSpot の取引 (0-3)
    Deal,
}

/// 照らす先の 1 件 (HubSpot の会社か取引)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExistingEntry {
    pub kind: ExistingKind,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub phone: String,
    /// 法人番号 (取引だけ。会社には項目が無い)
    #[serde(default)]
    pub houjin: String,
}

/// 重なりの 3 区分。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum OverlapBucket {
    /// 新しい
    New,
    /// HubSpot にある
    Existing,
    /// 判断が要る
    NeedsReview,
}

/// 一致した HubSpot の記録。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MatchedEntry {
    pub kind: ExistingKind,
    pub id: String,
    pub name: String,
    /// HubSpot で開く URL
    pub url: String,
    /// 何が一致したか (`houjin` / `houjin_branch` / `name` / `name_prefix` / `name_branch` / `phone`)
    pub matched_on: Vec<String>,
}

/// 判定した 1 行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ClassifiedRow {
    pub row_no: u32,
    pub company_name: String,
    pub address: String,
    pub phone: String,
    /// 受け取ったままの法人番号
    #[serde(default)]
    pub houjin: String,
    pub has_job: Option<bool>,
    #[serde(default)]
    pub industry: String,
    #[serde(default)]
    pub employees: Option<u32>,
    pub bucket: OverlapBucket,
    /// 判定の理由 (必ず 1 つ以上)
    pub reasons: Vec<String>,
    /// 電話番号が無いか、9 桁に足りなくて比較できなかった (法人番号で HubSpot にあると分かった行は false)
    pub no_phone: bool,
    /// 同じリストの中で重なる先頭の行番号
    pub duplicate_of: Option<u32>,
    /// 一致した HubSpot の記録
    pub matched: Vec<MatchedEntry>,
    /// 配る案の行き先 (新しい行と、その行と同じ会社かもしれない同じリストの中の行)
    pub team: Option<Team>,
    /// 配る案の担当 (設定が空なら null)
    pub assignee: Option<String>,
}

/// HubSpot の記録へ開く URL。
fn record_url(kind: ExistingKind, id: &str, portal_id: &str) -> String {
    let record = match kind {
        ExistingKind::Company => crate::hubspot::RecordType::Company,
        ExistingKind::Deal => crate::hubspot::RecordType::Deal,
    };
    crate::hubspot::deep_link::record_url(portal_id, record, id)
}

/// 前の行に、社名が前方一致するもの (どちらが長くてもよい) があれば、その行番号。
fn similar_in_list(seen: &BTreeMap<String, (u32, bool)>, key: &NameKey) -> Option<u32> {
    if let Some((row, _)) = shorter_prefixes(key).find_map(|p| seen.get(p)) {
        return Some(*row);
    }
    let len = key.name.chars().count();
    seen.range(key.name.clone()..)
        .take_while(|(other, _)| other.starts_with(&key.name))
        .find(|(_, (_, branch))| len >= min_prefix(*branch))
        .map(|(_, (row, _))| *row)
}

/// 受け取った行を 3 つに分ける。
///
/// `existing` が `None` のときは **HubSpot と照らさない**。このときは「新しい」を作らない
/// (照らしていないのに新しいと出すと、重なっている会社を取り込み用の CSV に混ぜてしまうため)。
pub fn classify(
    rows: &[ReceivedRow],
    existing: Option<&[ExistingEntry]>,
    portal_id: &str,
) -> Vec<ClassifiedRow> {
    // HubSpot 側の索引 (社名の正規化 / 電話番号の下 9 桁 / 前方一致用の並び)
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_phone: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_houjin: HashMap<String, Vec<usize>> = HashMap::new();
    let mut sorted_names: Vec<(String, usize, bool)> = Vec::new();
    let mut by_branch: HashMap<String, Vec<usize>> = HashMap::new();
    if let Some(list) = existing {
        for (i, entry) in list.iter().enumerate() {
            let key = name_key(&entry.name);
            for k in key.branch_keys() {
                by_branch.entry(k).or_default().push(i);
            }
            let NameKey { name, branch } = key;
            if !name.is_empty() {
                by_name.entry(name.clone()).or_default().push(i);
                sorted_names.push((name, i, branch));
            }
            if let Some(tail) = phone_tail9(&entry.phone) {
                by_phone.entry(tail).or_default().push(i);
            }
            if let Some(h) = norm_houjin(&entry.houjin) {
                by_houjin.entry(h).or_default().push(i);
            }
        }
        sorted_names.sort();
    }

    // 同じリストの中の索引 (先頭の行だけを見る)
    let mut seen_name: BTreeMap<String, (u32, bool)> = BTreeMap::new();
    let mut seen_phone: HashMap<String, u32> = HashMap::new();
    let mut seen_branch: HashMap<String, u32> = HashMap::new();

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let key = name_key(&row.company_name);
        let name = key.name.clone();
        let branch_keys = key.branch_keys();
        let tail = phone_tail9(&row.phone);

        let mut reasons: Vec<String> = Vec::new();
        let mut matched: Vec<MatchedEntry> = Vec::new();
        let mut name_exact = false;
        let mut phone_hit = false;
        let mut prefix_hit = false;
        let mut branch_hit = false;
        let mut both_same_entry = false;
        // 法人番号が同じ記録。拠点の名前も同じか、違うか
        let mut houjin_hit = false;
        let mut houjin_branch_hit = false;
        let mut truncated = false;

        if let Some(list) = existing {
            let mut hit: HashMap<usize, Vec<&'static str>> = HashMap::new();
            if !name.is_empty() {
                for i in by_name.get(&name).into_iter().flatten() {
                    hit.entry(*i).or_default().push("name");
                }
                // 既存の社名が、受け取った社名の先頭と一致する (例: `サンプル測量` ⊂ `サンプル測量東京`)
                for prefix in shorter_prefixes(&key) {
                    for i in by_name.get(prefix).into_iter().flatten() {
                        hit.entry(*i).or_default().push("name_prefix");
                    }
                }
                // 受け取った社名が、既存の社名の先頭と一致する
                let start =
                    sorted_names.partition_point(|(other, ..)| other.as_str() < name.as_str());
                let len = name.chars().count();
                for (other, i, branch) in sorted_names[start..]
                    .iter()
                    .take_while(|(other, ..)| other.starts_with(name.as_str()))
                {
                    if other != &name && len >= min_prefix(*branch) {
                        hit.entry(*i).or_default().push("name_prefix");
                    }
                }
                // 支店どうし (社名の後ろの支店の名前だけが違う)
                for i in branch_keys
                    .iter()
                    .filter_map(|k| by_branch.get(k))
                    .flatten()
                {
                    let on = hit.entry(*i).or_default();
                    if on.is_empty() {
                        on.push("name_branch");
                    }
                }
            }
            if let Some(t) = &tail {
                for i in by_phone.get(t).into_iter().flatten() {
                    hit.entry(*i).or_default().push("phone");
                }
            }
            if let Some(h) = norm_houjin(&row.houjin) {
                let same: Vec<usize> = by_houjin.get(&h).cloned().unwrap_or_default();
                let mut names: HashMap<(ExistingKind, &str), Vec<&str>> = HashMap::new();
                for e in same.iter().map(|i| &list[*i]) {
                    names.entry((e.kind, &e.id)).or_default().push(&e.name);
                }
                let here: HashSet<(ExistingKind, &str)> = names
                    .into_iter()
                    .filter(|(_, n)| same_site(&row.company_name, n))
                    .map(|(k, _)| k)
                    .collect();
                for i in same {
                    let ok = here.contains(&(list[i].kind, list[i].id.as_str()));
                    houjin_hit |= ok;
                    houjin_branch_hit |= !ok;
                    hit.entry(i)
                        .or_default()
                        .push(if ok { "houjin" } else { "houjin_branch" });
                }
            }

            let mut idx: Vec<usize> = hit.keys().copied().collect();
            idx.sort_unstable();
            for i in idx {
                let on = hit.get(&i).cloned().unwrap_or_default();
                let has_name = on.contains(&"name");
                let has_phone = on.contains(&"phone");
                if has_name && has_phone {
                    both_same_entry = true;
                }
                name_exact |= has_name;
                phone_hit |= has_phone;
                prefix_hit |= on.contains(&"name_prefix");
                branch_hit |= on.contains(&"name_branch");
                let entry = &list[i];
                // 1 つの取引を、取引名と会社名の 2 つの名前で渡すことがある ([`hubspot`])
                if let Some(same) = matched
                    .iter_mut()
                    .find(|m| m.kind == entry.kind && m.id == entry.id)
                {
                    for o in on {
                        if !same.matched_on.iter().any(|m| m == o) {
                            same.matched_on.push(o.to_string());
                        }
                    }
                    continue;
                }
                matched.push(MatchedEntry {
                    kind: entry.kind,
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    url: record_url(entry.kind, &entry.id, portal_id),
                    matched_on: on.into_iter().map(str::to_string).collect(),
                });
            }
            // 同じ会社だと言えるものだけ残す (ほかは理由に書く)
            if both_same_entry || houjin_hit {
                matched.retain(|m| {
                    let on = |k: &str| m.matched_on.iter().any(|x| x == k);
                    on("houjin") || (on("name") && on("phone"))
                });
            }
            if matched.len() > MAX_MATCHED {
                matched.truncate(MAX_MATCHED);
                truncated = true;
            }
        }

        let no_phone = tail.is_none() && !houjin_hit;

        // 同じリストの中の重なり (先頭の行番号)
        let mut duplicate_of: Option<u32> = None;
        let mut duplicate_reason: Option<String> = None;
        if !name.is_empty() {
            if let Some((first, _)) = seen_name.get(&name) {
                duplicate_of = Some(*first);
                duplicate_reason = Some(format!(
                    "同じリストの {} 行目と社名が同じ（正規化後が一致）",
                    first
                ));
            } else if let Some(first) = similar_in_list(&seen_name, &key) {
                duplicate_of = Some(first);
                duplicate_reason = Some(format!(
                    "同じリストの {first} 行目と社名が前方一致（支店名・表記の違いの可能性）"
                ));
            } else if let Some(first) = branch_keys.iter().find_map(|k| seen_branch.get(k)) {
                duplicate_of = Some(*first);
                duplicate_reason = Some(format!(
                    "同じリストの {first} 行目と、支店の名前だけが違う（同じ会社の支店どうしの可能性）"
                ));
            }
        }
        for k in branch_keys {
            seen_branch.entry(k).or_insert(row.row_no);
        }
        if let Some(t) = &tail {
            if let Some(first) = seen_phone.get(t) {
                match duplicate_of {
                    None => {
                        duplicate_of = Some(*first);
                        duplicate_reason = Some(format!(
                            "同じリストの {} 行目と電話番号の下 9 桁が同じ（社名は違う。代表番号の可能性）",
                            first
                        ));
                    }
                    Some(_) => {
                        if let Some(r) = &duplicate_reason {
                            duplicate_reason =
                                Some(format!("{}。{} 行目と電話番号の下 9 桁も同じ", r, first));
                        }
                    }
                }
            }
        }
        if !name.is_empty() {
            seen_name
                .entry(name.clone())
                .or_insert((row.row_no, key.branch));
        }
        if let Some(t) = &tail {
            seen_phone.entry(t.clone()).or_insert(row.row_no);
        }

        let broken = broken_numbers(&row.phone, &row.houjin);
        let bucket = if houjin_hit {
            reasons.push(
                "法人番号が HubSpot の会社か取引と同じ（支店・拠点の名前の違いも無い）".to_string(),
            );
            OverlapBucket::Existing
        } else if both_same_entry {
            reasons.push(
                "社名の正規化と電話番号の下 9 桁が、同じ HubSpot の記録に一致した".to_string(),
            );
            OverlapBucket::Existing
        } else {
            if let Some(r) = &duplicate_reason {
                reasons.push(r.clone());
            }
            if no_phone {
                reasons.push(
                    "電話番号が無いか 9 桁に足りない（番号なし。件数を出すだけで配らない）"
                        .to_string(),
                );
            }
            if name.is_empty() {
                reasons.push(
                    "社名を正規化すると空になる（法人格だけの表記。社名の確認が要る）".to_string(),
                );
            }
            reasons.extend(broken.iter().map(|r| r.to_string()));
            match existing {
                None => reasons.push(
                    "HubSpot の会社・取引と照らしていない（照合のデータが無いため、新しいとは判定しない）"
                        .to_string(),
                ),
                Some(_) => {
                    if name_exact && phone_hit {
                        reasons.push(
                            "社名の正規化は一致するが、電話番号の下 9 桁が一致する記録は別の会社だった"
                                .to_string(),
                        );
                    } else if name_exact {
                        reasons
                            .push("社名の正規化は一致するが、電話番号の下 9 桁が一致しない".to_string());
                    } else if phone_hit {
                        reasons.push(
                            "電話番号の下 9 桁は一致するが、社名の正規化は一致しない（代表番号の可能性）"
                                .to_string(),
                        );
                    }
                    if houjin_branch_hit {
                        reasons.push(
                            "法人番号は HubSpot の会社か取引と同じだが、支店・拠点の名前が違う（同じ会社の別の拠点の可能性）"
                                .to_string(),
                        );
                    }
                    if prefix_hit {
                        reasons.push(
                            "社名は前方一致だが完全一致ではない（支店名・表記の違いの可能性）"
                                .to_string(),
                        );
                    }
                    if branch_hit {
                        reasons.push(
                            "支店の名前だけが違う記録がある（同じ会社の支店どうしの可能性）"
                                .to_string(),
                        );
                    }
                    if !name_exact
                        && !phone_hit
                        && !prefix_hit
                        && !branch_hit
                        && !houjin_branch_hit
                        && !no_phone
                        && !name.is_empty()
                    {
                        reasons.push("社名の正規化も電話番号の下 9 桁も一致しない".to_string());
                    }
                    if truncated {
                        reasons.push(format!(
                            "一致した HubSpot の記録が {} 件を超える（一部だけ表示）",
                            MAX_MATCHED
                        ));
                    }
                }
            }
            if reasons.is_empty() {
                // ここに落ちることは無いはずだが、理由の無い行を作らない
                reasons.push("判定の理由を作れなかった（要確認）".to_string());
            }
            // 人が見て決めた行は、似た記録があっても新しいにする (照らしていない・番号なし・社名が読めない行は別)
            if row.decided_new
                && existing.is_some()
                && !no_phone
                && !name.is_empty()
                && broken.is_empty()
            {
                reasons.insert(0, "人が「新しい」と決めた".to_string());
                duplicate_of = None;
                OverlapBucket::New
            } else if name_exact
                || phone_hit
                || prefix_hit
                || branch_hit
                || houjin_branch_hit
                || duplicate_of.is_some()
                || no_phone
                || name.is_empty()
                || !broken.is_empty()
                || existing.is_none()
            {
                OverlapBucket::NeedsReview
            } else {
                OverlapBucket::New
            }
        };

        out.push(ClassifiedRow {
            row_no: row.row_no,
            company_name: row.company_name.clone(),
            address: row.address.clone(),
            phone: row.phone.clone(),
            houjin: row.houjin.clone(),
            has_job: row.has_job,
            industry: row.industry.clone(),
            employees: row.employees,
            bucket,
            reasons,
            no_phone,
            duplicate_of,
            matched,
            team: None,
            assignee: None,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// 配る案
// ---------------------------------------------------------------------------

/// 配る先。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Team {
    Fs,
    Bpo,
}

/// 配る案の割り方 (設定で変える。担当の名前は公開リポジトリに書かない)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignConfig {
    /// 新しい会社のうち BPO に回す割合 (0〜100)。
    /// 書かなければ、FS と BPO の担当全員の件数が均等になるように割る (D103)。
    /// どちらかの担当が空のときは人数で割れないので 50
    #[serde(default)]
    pub bpo_share_percent: Option<u32>,
    /// FS の担当 (空なら担当なしのまま、FS の件数だけ出す)
    #[serde(default)]
    pub fs_assignees: Vec<String>,
    /// BPO の担当
    #[serde(default)]
    pub bpo_assignees: Vec<String>,
    /// 配る基準 (業種・地域・規模)。上から見て、最初に当たったものを使う。
    /// 既定は空 (基準はまだ決まっていない。D103)
    #[serde(default)]
    pub rules: Vec<AssignRule>,
}

/// 配る基準 1 つ。書いた条件のすべてに当たる会社を `team` に配る。
/// 値が無い会社 (業種・従業員数の列が無いなど) は、その条件に当たらない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignRule {
    /// 業種 (どれか 1 つを含む)
    #[serde(default)]
    pub industries: Vec<String>,
    /// 所在地の頭 (「大阪府」など。どれか 1 つで始まる)
    #[serde(default)]
    pub regions: Vec<String>,
    /// 従業員数の下限・上限 (両端を含む)
    #[serde(default)]
    pub employees_min: Option<u32>,
    #[serde(default)]
    pub employees_max: Option<u32>,
    pub team: Team,
    /// 担当 (空ならチームの担当全員)
    #[serde(default)]
    pub assignees: Vec<String>,
}

impl AssignRule {
    fn has_condition(&self) -> bool {
        !self.industries.is_empty()
            || !self.regions.is_empty()
            || self.employees_min.is_some()
            || self.employees_max.is_some()
    }

    fn matches(&self, row: &ClassifiedRow) -> bool {
        let folded = |s: &str| -> String { s.nfkc().filter(|c| !c.is_whitespace()).collect() };
        let industry = folded(&row.industry);
        let address = folded(&row.address);
        // 郵便番号から始まる所在地は、番号の後ろから見る
        let address =
            address.trim_start_matches(|c: char| c == '〒' || c == '-' || c.is_ascii_digit());
        let size_set = self.employees_min.is_some() || self.employees_max.is_some();
        (self.industries.is_empty()
            || self
                .industries
                .iter()
                .any(|v| industry.contains(&folded(v))))
            && (self.regions.is_empty()
                || self.regions.iter().any(|v| address.starts_with(&folded(v))))
            && (!size_set
                || row.employees.is_some_and(|n| {
                    self.employees_min.is_none_or(|min| n >= min)
                        && self.employees_max.is_none_or(|max| n <= max)
                }))
    }
}

impl AssignConfig {
    /// 設定 JSON を読む。壊れていれば既定にしない (誤った割り方で案を出さないため `Err`)。
    pub fn from_json(json: &str) -> Result<Self, String> {
        let cfg: Self = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if cfg.bpo_share_percent.is_some_and(|p| p > 100) {
            return Err("bpo_share_percent は 0〜100 です".to_string());
        }
        let blank = |v: &[String]| v.iter().any(|s| s.trim().is_empty());
        for (i, rule) in cfg.rules.iter().enumerate() {
            // 条件の無い基準は全部の会社に当たるので、書き忘れとみなす
            if !rule.has_condition() {
                return Err(format!("rules の {} 番目に条件がありません", i + 1));
            }
            if blank(&rule.industries) || blank(&rule.regions) || blank(&rule.assignees) {
                return Err(format!("rules の {} 番目に空の値があります", i + 1));
            }
        }
        Ok(cfg)
    }

    /// 環境変数 `FLOW_LIST_INTAKE_ASSIGN` (JSON) の値から読む。無ければ既定。
    pub fn from_env_value(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim).filter(|s| !s.is_empty()) {
            Some(json) => Self::from_json(json),
            None => Ok(Self::default()),
        }
    }
}

/// 担当ごとの件数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AssigneeCount {
    pub team: Team,
    pub assignee: String,
    pub count: u32,
}

/// 配る案 (案だけ。HubSpot には書かない)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Plan {
    /// 案に入れた行の数 (新しい行だけ)
    pub total: u32,
    pub fs_count: u32,
    pub bpo_count: u32,
    /// 担当ごとの件数 (担当の設定が無いときは空)
    pub per_assignee: Vec<AssigneeCount>,
    /// 担当が決まらない行の数
    pub unassigned: u32,
    /// 同じリストの中の先の行と同じ会社かもしれないので、同じ担当にまとめた行の数
    /// (`total` には入れない。取り込み用の CSV にも入れない)
    pub same_company: u32,
}

/// 新しい行に、配る案 (FS / BPO と担当) を付ける。
///
/// 割り方 (D103): 会社ごとに 1 件と数え、件数が均等になるように割る。
/// 1. 配る基準 ([`AssignRule`]) に当たれば、そのチーム
/// 2. BPO の割合の設定があれば、上から順にその割合で FS / BPO に分ける
/// 3. どちらも無ければ、FS と BPO の担当全員から選ぶ (担当が空のチームがあれば半分ずつ)
///
/// 担当は、選べる人のうち、いま一番件数の少ない人 (同じなら設定の並びの順)。
/// 同じリストの中の先の行と重なる行 (支店・表記の違い) は、先の行と同じ担当にまとめる。
pub fn build_plan(rows: &mut [ClassifiedRow], cfg: &AssignConfig) -> Plan {
    let members = |team: Team| match team {
        Team::Fs => &cfg.fs_assignees,
        Team::Bpo => &cfg.bpo_assignees,
    };
    let everyone: Vec<(Team, &String)> = [Team::Fs, Team::Bpo]
        .into_iter()
        .flat_map(|t| members(t).iter().map(move |n| (t, n)))
        .collect();
    let by_person = cfg.bpo_share_percent.is_none()
        && !cfg.fs_assignees.is_empty()
        && !cfg.bpo_assignees.is_empty();
    let share = u64::from(cfg.bpo_share_percent.unwrap_or(50).min(100));

    let mut fs_count = 0u32;
    let mut bpo_count = 0u32;
    let mut unassigned = 0u32;
    let mut per: HashMap<(Team, String), u32> = HashMap::new();
    let mut index: u64 = 0;

    for row in rows.iter_mut() {
        if row.bucket != OverlapBucket::New {
            continue;
        }
        let rule = cfg.rules.iter().find(|r| r.matches(row));
        let of_team = |team: Team, names: &'_ Vec<String>| -> Vec<(Team, String)> {
            names.iter().map(|n| (team, n.clone())).collect()
        };
        let (team, people) = match rule {
            Some(r) if !r.assignees.is_empty() => (r.team, of_team(r.team, &r.assignees)),
            Some(r) => (r.team, of_team(r.team, members(r.team))),
            None if by_person => (
                Team::Fs,
                everyone.iter().map(|(t, n)| (*t, (*n).clone())).collect(),
            ),
            None => {
                // 端数が出ないよう、累積で判定する (例: 50% なら 1 行おき)
                let before = (index * share) / 100;
                index += 1;
                let team = if (index * share) / 100 > before {
                    Team::Bpo
                } else {
                    Team::Fs
                };
                (team, of_team(team, members(team)))
            }
        };
        let picked = people
            .into_iter()
            .min_by_key(|p| per.get(p).copied().unwrap_or(0));
        let team = picked.as_ref().map_or(team, |(t, _)| *t);
        match team {
            Team::Fs => fs_count += 1,
            Team::Bpo => bpo_count += 1,
        }
        row.team = Some(team);
        row.assignee = picked.as_ref().map(|(_, name)| name.clone());
        match picked {
            Some(key) => *per.entry(key).or_insert(0) += 1,
            None => unassigned += 1,
        }
    }

    // 同じ会社かもしれない行を、先の行と同じ担当にまとめる。
    // HubSpot の記録に当たった行と番号なしの行は、人が見てから決めるので付けない
    let mut given: HashMap<u32, (Option<Team>, Option<String>)> = HashMap::new();
    let mut same_company = 0u32;
    for row in rows.iter_mut() {
        if row.bucket == OverlapBucket::NeedsReview && row.matched.is_empty() && !row.no_phone {
            if let Some((team @ Some(_), assignee)) =
                row.duplicate_of.and_then(|first| given.get(&first))
            {
                row.team = *team;
                row.assignee = assignee.clone();
                same_company += 1;
            }
        }
        given.insert(row.row_no, (row.team, row.assignee.clone()));
    }

    let mut per_assignee: Vec<AssigneeCount> = per
        .into_iter()
        .map(|((team, assignee), count)| AssigneeCount {
            team,
            assignee,
            count,
        })
        .collect();
    per_assignee.sort_by(|a, b| {
        (a.team == Team::Bpo, &a.assignee).cmp(&(b.team == Team::Bpo, &b.assignee))
    });

    Plan {
        total: fs_count + bpo_count,
        fs_count,
        bpo_count,
        per_assignee,
        unassigned,
        same_company,
    }
}

// ---------------------------------------------------------------------------
// 取り込み用の CSV
// ---------------------------------------------------------------------------

/// 式として読まれうる先頭の文字 (CSV インジェクション対策)。
const FORMULA_PREFIXES: [char; 10] = ['=', '+', '-', '@', '＝', '＋', '－', '＠', '\t', '\r'];

/// 先頭が `= + - @` (タブ・改行も) の値を、式として読まれないようにする。
///
/// 先頭に `'` を足す (表計算ソフトはテキストとして読む)。値そのものは変えない。
pub fn guard_csv_value(value: &str) -> String {
    let dangerous = value
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| FORMULA_PREFIXES.contains(&c));
    if dangerous {
        format!("'{value}")
    } else {
        value.to_string()
    }
}

/// 人が表計算ソフトで開いて保存し直す一覧に書く番号。
///
/// 数字だけの番号は、そのまま書くと保存し直したときに頭の 0 が消えたり `1.23457E+12` になったりする。
/// 先頭に `'` を付けて文字として残す (読み込むときに [`number_cell`] が外す)。
fn csv_number(value: &str) -> String {
    let digits: String = value.nfkc().collect();
    if !digits.is_empty() && digits.trim().chars().all(|c| c.is_ascii_digit()) {
        format!("'{value}")
    } else {
        guard_csv_value(value)
    }
}

/// 保存し直したときに壊れたと思われる番号か (`1.23E+12` の形)。
fn exponent_form(raw: &str) -> bool {
    static EXP: OnceLock<regex::Regex> = OnceLock::new();
    let folded: String = raw.nfkc().collect();
    EXP.get_or_init(|| regex::Regex::new(r"(?i)^\s*\d+(?:\.\d+)?e\+?\d+\s*$").expect("正規表現"))
        .is_match(&folded)
}

/// 取り込みに回してはいけない番号の理由。元の値が分からないので、直さずに止めて知らせる。
///
/// - 電話番号: 9 桁以上あるのに 0 で始まらない (頭の 0 が消えた)・指数の形
/// - 法人番号: 値があるのに 13 桁で読めない (法人番号が同じ会社を見落とす)
fn broken_numbers(phone: &str, houjin: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    let digits = first_number(phone);
    if exponent_form(phone) || (digits.len() >= 9 && !digits.starts_with('0')) {
        out.push("電話番号が 0 で始まっていない（表計算ソフトで保存し直して頭の 0 が消えた可能性。元のファイルの番号に直す）");
    }
    if houjin.nfkc().any(|c| c.is_ascii_digit()) && norm_houjin(houjin).is_none() {
        out.push("法人番号が 13 桁で読めない（保存し直して壊れた可能性。元のファイルの番号に直すか、分からなければ空にする）");
    }
    out
}

/// 取り込み用の CSV に書く電話番号。
///
/// 受け取ったままの値が数字・ハイフン・括弧・空白だけで、数字か括弧で始まればそのまま書く。
/// それ以外 (`+81` で始まる・全角の数字・番号が 2 つ・内線付きなど) は、最初の番号の数字だけにする。式として読まれうる先頭を残さないため。
pub fn phone_for_csv(raw: &str) -> String {
    let folded: String = raw.nfkc().collect();
    let trimmed = folded.trim();
    let safe = trimmed
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || c == '(')
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '(' | ')' | ' '));
    if safe && trimmed.chars().filter(char::is_ascii_digit).count() == first_number(raw).len() {
        return trimmed.to_string();
    }
    first_number(raw)
}

/// 取り込み用の CSV の見出し。1 行で会社と取引を入れる。「会社_」「取引_」の後ろは HubSpot の項目の表示名
/// (前の新規候補の取り込みと同じ書き方。最後の 1 列は取り込まない)。
pub const CSV_HEADERS: [&str; 16] = [
    "会社_会社名",
    "会社_電話番号",
    "会社_住所",
    "会社_法人番号",
    "会社_従業員数",
    "取引_取引名",
    "取引_パイプライン",
    "取引_取引ステージ",
    "取引_担当者",
    "取引_インポート名",
    "取引_電話",
    "取引_本社住所",
    "取引_法人番号",
    "取引_企業全体人数（従業員数）",
    "取引_産業分類",
    "参考_求人（取り込まない）",
];

/// 取り込み先のステージ (どちらのパイプラインも同じ名前)。「配ったリストに架電する」(J04) が数えるステージ
const IMPORT_STAGE: &str = "未済";

impl Team {
    /// 取り込み先のパイプラインの ID と名前 (HubSpot の取り込みは名前で合わせる。名前が変わったら試験が落ちる)
    fn pipeline(self) -> (&'static str, &'static str) {
        match self {
            Team::Fs => ("default", "リクロジ受注管理_アポ前"),
            Team::Bpo => ("753186575", "bpo_リクロジ"),
        }
    }
}

fn csv_text(headers: &[&str], rows: impl Iterator<Item = Vec<String>>) -> String {
    let mut writer = csv::WriterBuilder::new().from_writer(Vec::new());
    let _ = writer.write_record(headers);
    for row in rows {
        let _ = writer.write_record(row);
    }
    let body = writer.into_inner().unwrap_or_default();
    format!("\u{feff}{}", String::from_utf8_lossy(&body))
}

fn job_text(v: Option<bool>) -> String {
    match v {
        Some(true) => "あり",
        Some(false) => "なし",
        None => "",
    }
    .to_string()
}

/// 取り込み用の CSV に入れる行か。
///
/// 担当が空のまま取り込むと、「取り込んだリストを配る」にも「配ったリストに架電する」にも数えられず、だれにも
/// 見えなくなる。HubSpot の取り込みは担当をメールアドレスで合わせるので、メールの形でない担当も空になる。
fn importable(row: &ClassifiedRow) -> bool {
    row.bucket == OverlapBucket::New
        && row.team.is_some()
        && row.assignee.as_deref().is_some_and(|a| a.contains('@'))
}

/// 取り込み用の CSV を作る (担当の決まった新しい行だけ。判断が要る行は混ぜない)。
///
/// 文字コードは UTF-8 (BOM 付き。表計算ソフトで日本語が化けないように)。
pub fn to_csv(rows: &[ClassifiedRow], import_name: &str) -> String {
    let new = rows.iter().filter(|r| importable(r));
    csv_text(
        &CSV_HEADERS,
        new.map(|row| {
            let name = guard_csv_value(&row.company_name);
            let address = guard_csv_value(&row.address);
            let phone = guard_csv_value(&phone_for_csv(&row.phone));
            // 13 桁でない番号は、HubSpot の法人番号に入れない
            let houjin = norm_houjin(&row.houjin).unwrap_or_default();
            let employees = row.employees.map(|n| n.to_string()).unwrap_or_default();
            let team = row.team.map(Team::pipeline);
            vec![
                name.clone(),
                phone.clone(),
                address.clone(),
                houjin.clone(),
                employees.clone(),
                name,
                team.map_or("", |(_, label)| label).to_string(),
                team.map_or("", |_| IMPORT_STAGE).to_string(),
                guard_csv_value(row.assignee.as_deref().unwrap_or("")),
                import_name.to_string(),
                phone,
                address,
                houjin,
                employees,
                guard_csv_value(&row.industry),
                job_text(row.has_job),
            ]
        }),
    )
}

/// 「判断が要る」行の一覧の見出し。人が「判断」に「新しい」と書いて、そのまま読み込み直す
pub const REVIEW_CSV_HEADERS: [&str; 10] = [
    "会社名",
    "所在地",
    "電話番号",
    "法人番号",
    "求人",
    "業種",
    "従業員数",
    "判断",
    "確かめること",
    "似ている HubSpot の記録",
];

/// 「判断が要る」行のうち、番号のあるもの (番号なしは別の一覧)
fn in_review(row: &&ClassifiedRow) -> bool {
    row.bucket == OverlapBucket::NeedsReview && !row.no_phone
}

pub fn to_review_csv(rows: &[ClassifiedRow]) -> String {
    csv_text(
        &REVIEW_CSV_HEADERS,
        rows.iter().filter(in_review).map(|row| {
            let matched: Vec<String> = (row.matched.iter().take(5))
                .map(|m| format!("{} {}", m.name, m.url))
                .collect();
            vec![
                guard_csv_value(&row.company_name),
                guard_csv_value(&row.address),
                csv_number(&row.phone),
                csv_number(&row.houjin),
                job_text(row.has_job),
                guard_csv_value(&row.industry),
                row.employees.map(|n| n.to_string()).unwrap_or_default(),
                String::new(),
                guard_csv_value(&row.reasons.join("／")),
                guard_csv_value(&matched.join("／")),
            ]
        }),
    )
}

/// 番号なしの会社の一覧の見出し。電話番号を入れて、そのままもう一度読み込める ([`parse_received`])。
pub const NO_PHONE_CSV_HEADERS: [&str; 8] = [
    "会社名",
    "所在地",
    "電話番号",
    "法人番号",
    "求人",
    "業種",
    "従業員数",
    "確かめること",
];

/// 番号なしの会社の一覧 (D101)。この一覧の番号を調べるのは人 (HubSpot にある会社の番号の候補は [`super::phone_candidates`])。
pub fn to_no_phone_csv(rows: &[ClassifiedRow]) -> String {
    csv_text(
        &NO_PHONE_CSV_HEADERS,
        rows.iter().filter(|r| r.no_phone).map(|row| {
            vec![
                guard_csv_value(&row.company_name),
                guard_csv_value(&row.address),
                csv_number(&row.phone),
                csv_number(&row.houjin),
                job_text(row.has_job),
                guard_csv_value(&row.industry),
                row.employees.map(|n| n.to_string()).unwrap_or_default(),
                guard_csv_value(&row.reasons.join("／")),
            ]
        }),
    )
}

// ---------------------------------------------------------------------------
// 応答の形
// ---------------------------------------------------------------------------

/// 件数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct IntakeCounts {
    /// 読めた行
    pub total: u32,
    pub new: u32,
    pub existing: u32,
    pub needs_review: u32,
    /// 番号なし
    pub no_phone: u32,
    /// 同じリストの中の重なり
    pub within_list_duplicates: u32,
    /// 社名が空で読まなかった行
    pub skipped: u32,
}

/// 照合したデータの出どころ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HubspotSource {
    /// 照らしていない
    None,
    /// 確かめ用に渡された JSON (本物の HubSpot ではない)
    Request,
    /// HubSpot の会社・取引を全部読んだ
    Hubspot,
}

/// `POST /api/admin/flow/list-intake` の応答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ListIntakeResponse {
    pub limits: IntakeLimits,
    pub hubspot_source: HubspotSource,
    /// 照らした HubSpot の記録の数
    pub existing_count: u32,
    /// 検出した文字コード
    pub encoding: String,
    pub counts: IntakeCounts,
    pub rows: Vec<ClassifiedRow>,
    pub plan: Plan,
    /// 取り込み用の CSV (担当の決まった新しい行だけ)。本物の HubSpot と照らし終わるまで空 (D60)
    pub csv: String,
    /// 取り込み用の CSV に入れた行の数
    pub import_count: u32,
    /// 番号なしの会社の一覧の CSV (人が番号を調べる。1 件も無ければ空)
    pub no_phone_csv: String,
    /// 「判断が要る」行の一覧の CSV (人が「判断」に「新しい」と書いて読み込み直す。照らし終わるまで・1 件も無ければ空)
    pub review_csv: String,
    /// 人に見せる注意 (読まなかった行・上限など)
    pub problems: Vec<String>,
}

/// 受け取れなかったときの応答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ListIntakeErrorResponse {
    pub error_kind: String,
    pub message: String,
}

fn counts_of(rows: &[ClassifiedRow], skipped: u32) -> IntakeCounts {
    let mut c = IntakeCounts {
        total: rows.len() as u32,
        skipped,
        ..IntakeCounts::default()
    };
    for row in rows {
        match row.bucket {
            OverlapBucket::New => c.new += 1,
            OverlapBucket::Existing => c.existing += 1,
            OverlapBucket::NeedsReview => c.needs_review += 1,
        }
        if row.no_phone {
            c.no_phone += 1;
        }
        if row.duplicate_of.is_some() {
            c.within_list_duplicates += 1;
        }
    }
    c
}

/// 元のファイルの行番号を並べる (多いときは先頭の 20 件)。
fn line_list(lines: &[u32]) -> String {
    let shown: Vec<String> = lines.iter().take(20).map(u32::to_string).collect();
    let rest = lines.len() - shown.len();
    format!(
        "見出しを 1 行目として {} 行目{}",
        shown.join("・"),
        if rest > 0 {
            format!(" ほか {rest} 件")
        } else {
            String::new()
        }
    )
}

/// 受け取ったバイト列から、応答までを作る (確かめ用の記録で照らすか、照らさない)。
pub fn build_response(
    bytes: &[u8],
    existing: Option<&[ExistingEntry]>,
    assign: &AssignConfig,
    limits: &IntakeLimits,
    portal_id: &str,
) -> Result<ListIntakeResponse, IntakeError> {
    let parsed = parse_received(bytes, limits)?;
    let source = match existing {
        None => HubspotSource::None,
        Some(_) => HubspotSource::Request,
    };
    let count = existing.map_or(0, |l| l.len() as u32);
    Ok(respond(
        &parsed, existing, source, count, assign, limits, portal_id,
    ))
}

/// 取り込みの名前 (取引の「インポート名」。あとで、どのリストから来た取引かを探せるように)
fn import_name(now: chrono::DateTime<chrono::Utc>) -> String {
    let day = now.with_timezone(&crate::flow::detect::jst());
    format!("リストの受け取り_{}", day.format("%Y-%m-%d"))
}

/// 読めた行から応答を作る (純粋な部分。口からも試験からも同じ道を通す)。
///
/// `existing_count` は照らした記録の数 (`existing` には当たりうる記録だけが入っていることがある)。
fn respond(
    parsed: &ParsedList,
    existing: Option<&[ExistingEntry]>,
    source: HubspotSource,
    existing_count: u32,
    assign: &AssignConfig,
    limits: &IntakeLimits,
    portal_id: &str,
) -> ListIntakeResponse {
    let mut rows = classify(&parsed.rows, existing, portal_id);
    let plan = build_plan(&mut rows, assign);
    let counts = counts_of(&rows, parsed.skipped_rows.len() as u32);
    // 確かめ用の記録は HubSpot の一部かもしれず、そのまま取り込むと重複ができる。
    // 本物の HubSpot と照らすまで、取り込み用の CSV は作らない (D60)
    let checked = source == HubspotSource::Hubspot;
    let import_count = if checked {
        rows.iter().filter(|r| importable(r)).count() as u32
    } else {
        0
    };
    let csv = if import_count > 0 {
        to_csv(&rows, &import_name(chrono::Utc::now()))
    } else {
        String::new()
    };
    let no_phone_csv = if counts.no_phone > 0 {
        to_no_phone_csv(&rows)
    } else {
        String::new()
    };

    let reviews = rows.iter().filter(in_review).count();
    let review_csv = if source == HubspotSource::Hubspot && reviews > 0 {
        to_review_csv(&rows)
    } else {
        String::new()
    };

    let mut problems = Vec::new();
    let held = counts.new - import_count;
    if checked && held > 0 {
        let why = match (plan.unassigned, held.saturating_sub(plan.unassigned)) {
            (_, 0) => "担当が決まっていません".to_string(),
            (0, _) => "担当がメールアドレスの形ではありません".to_string(),
            (a, b) => format!("担当が決まっていない {a} 件・担当がメールアドレスの形でない {b} 件"),
        };
        problems.push(format!(
            "新しい会社のうち {held} 件は、取り込み用の CSV に入れていません（{why}）。担当が空のまま取り込むと、「取り込んだリストを配る」にも「配ったリストに架電する」にも出なくなるためです。設定（FLOW_LIST_INTAKE_ASSIGN）に担当をメールアドレスで入れて、もう一度照らしてください"
        ));
    }
    let broken: Vec<u32> = (rows.iter())
        .filter(|r| r.bucket == OverlapBucket::NeedsReview)
        .filter(|r| !broken_numbers(&r.phone, &r.houjin).is_empty())
        .map(|r| r.row_no)
        .collect();
    if !broken.is_empty() {
        let shown: Vec<String> = broken.iter().take(10).map(u32::to_string).collect();
        let rest = broken.len() - shown.len();
        problems.push(format!(
            "電話番号か法人番号が壊れている行が {} 件あります（データの {} 行目{}）。表計算ソフトで保存し直すと、頭の 0 が消えたり 1.23E+12 の形になったりします。「新しい」と書いてあっても取り込みに回していません。元のファイルの番号に直して、もう一度照らしてください",
            broken.len(),
            shown.join("・"),
            if rest > 0 { format!(" ほか {rest} 件") } else { String::new() }
        ));
    }
    if !parsed.skipped_rows.is_empty() {
        problems.push(format!(
            "会社名が空の行が {} 件ありました（読まずに数だけ出しました）",
            parsed.skipped_rows.len()
        ));
    }
    if !parsed.unreadable_lines.is_empty() {
        problems.push(format!(
            "読めない行が {} 件ありました（{}。列の数が見出しと合いません）。この行は判定にも件数にも入っていません",
            parsed.unreadable_lines.len(),
            line_list(&parsed.unreadable_lines)
        ));
    }
    if !parsed.loose_quote_lines.is_empty() {
        problems.push(format!(
            "引用符（\"）が閉じていない行が {} 件ありました（{}）。引用符を外して読んだので、値を確かめてください",
            parsed.loose_quote_lines.len(),
            line_list(&parsed.loose_quote_lines)
        ));
    }
    if existing.is_none() {
        problems.push(
            "HubSpot の会社・取引と照らしていません。全ての行が「判断が要る」になります。"
                .to_string(),
        );
    }
    let guarded: Vec<String> = rows
        .iter()
        .filter(|r| r.bucket == OverlapBucket::New)
        .filter(|r| {
            [&r.company_name, &r.address, &r.industry]
                .into_iter()
                .any(|v| guard_csv_value(v) != *v)
        })
        .map(|r| r.row_no.to_string())
        .collect();
    if !guarded.is_empty() {
        let rest = guarded.len().saturating_sub(10);
        problems.push(format!(
            "式として読まれる記号で始まる値があります（{} 行目{}）。CSV にすると先頭に ' が付くので、元の値を確かめてください",
            guarded[..guarded.len() - rest].join("・"),
            if rest > 0 {
                format!(" ほか {rest} 行")
            } else {
                String::new()
            }
        ));
    }
    if counts.no_phone > 0 {
        problems.push(format!(
            "電話番号が無い会社が {} 件あります（番号なし。配る案には入れていません。一覧を保存して番号を入れ、もう一度読み込めます）",
            counts.no_phone
        ));
    }
    if !checked && plan.unassigned > 0 {
        problems.push(format!(
            "配る案のうち {} 件は担当が設定されていません（設定で担当を足せます）",
            plan.unassigned
        ));
    }

    if plan.same_company > 0 {
        problems.push(format!(
            "同じリストの中で会社が重なっているかもしれない {} 件は、先の行と同じ担当にまとめました（件数にも取り込み用の CSV にも入れていません）",
            plan.same_company
        ));
    }

    ListIntakeResponse {
        limits: *limits,
        hubspot_source: source,
        existing_count,
        encoding: parsed.encoding.to_string(),
        counts,
        rows,
        plan,
        csv,
        import_count,
        no_phone_csv,
        review_csv,
        problems: problems
            .iter()
            .map(|p| crate::handlers::helpers::group_counts(p))
            .collect(),
    }
}

/// TS の型を書き出す (`handlers::app_api` のテストから呼ぶ)。
#[cfg(test)]
pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    ListIntakeResponse::export_all(cfg).expect("ListIntakeResponse");
    ListIntakeErrorResponse::export_all(cfg).expect("ListIntakeErrorResponse");
    super::phone_candidates::PhoneCandidatesResponse::export_all(cfg)
        .expect("PhoneCandidatesResponse");
    super::phone_candidates::PhoneCheckResponse::export_all(cfg).expect("PhoneCheckResponse");
    hubspot::ListIntakeCheckResponse::export_all(cfg).expect("ListIntakeCheckResponse");
}

// ---------------------------------------------------------------------------
// 管理者だけの口
// ---------------------------------------------------------------------------

/// 確かめ用の HubSpot 側 JSON の大きさの上限 (仮。1 MiB)。
pub const MAX_HUBSPOT_JSON_BYTES: usize = 1024 * 1024;

/// `POST /api/admin/flow/list-intake` (管理者だけ。`admin_routes` の `require_admin_mw` の内側)。
///
/// multipart/form-data:
/// - `file` (必須): 受け取ったリスト
/// - `hubspot` (任意): 確かめ用の HubSpot の記録 (JSON の配列)。**本物の HubSpot ではない**
/// - `check` (任意): `1` なら、HubSpot の会社・取引を裏で全部読んで照らす ([`hubspot`])。
///   すぐ 202 を返し、結果は同じパスの GET で取る。`hubspot` は使わない
///
/// 受け取った中身はログに出さない (出すのは大きさ・行数・件数だけ)。HubSpot には何も書かない。
pub async fn api_admin_list_intake(
    axum::extract::State(state): axum::extract::State<std::sync::Arc<crate::AppState>>,
    mut multipart: axum_extra::extract::Multipart,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    let limits = IntakeLimits::from_env();
    let assign = match AssignConfig::from_env_value(
        std::env::var("FLOW_LIST_INTAKE_ASSIGN").ok().as_deref(),
    ) {
        Ok(cfg) => cfg,
        Err(msg) => {
            tracing::warn!("list intake: assign config is invalid: {msg}");
            return error_response(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "assign_config",
                "配る案の設定が読めません。設定を確認してください。",
            );
        }
    };

    let mut file: Option<Vec<u8>> = None;
    let mut hubspot_json: Option<Vec<u8>> = None;
    let mut check = false;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(_) => {
                return error_response(
                    axum::http::StatusCode::BAD_REQUEST,
                    "bad_multipart",
                    "アップロードの形を読めませんでした。",
                );
            }
        };
        let name = field.name().unwrap_or("").to_string();
        if name == "check" {
            check = field.text().await.is_ok_and(|v| v.trim() == "1");
            continue;
        }
        if name != "file" && name != "hubspot" {
            continue;
        }
        let cap = if name == "file" {
            limits.max_bytes_u64()
        } else {
            MAX_HUBSPOT_JSON_BYTES as u64
        };
        // 上限を超えたら、その場で読むのを止める (全部読んでから確かめない)
        let mut buf: Vec<u8> = Vec::new();
        let mut field = field;
        loop {
            let chunk = match field.chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(_) => {
                    return error_response(
                        axum::http::StatusCode::BAD_REQUEST,
                        "bad_multipart",
                        "アップロードの形を読めませんでした。",
                    );
                }
            };
            let size = buf.len() as u64 + chunk.len() as u64;
            if size > cap {
                tracing::warn!(
                    "list intake: rejected {} part ({} bytes > limit {} bytes)",
                    name,
                    size,
                    cap
                );
                if name == "file" {
                    return error_response(
                        axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                        "too_large",
                        &IntakeError::TooLarge { size, limit: cap }.message(),
                    );
                }
                return error_response(
                    axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                    "too_large",
                    "確かめ用の HubSpot の記録が大きすぎます。",
                );
            }
            buf.extend_from_slice(&chunk);
        }
        if name == "file" {
            file = Some(buf);
        } else {
            hubspot_json = Some(buf);
        }
    }

    let Some(bytes) = file else {
        return error_response(
            axum::http::StatusCode::BAD_REQUEST,
            "no_file",
            "リストのファイルを選んでください。",
        );
    };

    if check {
        return hubspot::start(&state, bytes, assign, limits).await;
    }

    let existing: Option<Vec<ExistingEntry>> = match hubspot_json {
        None => None,
        Some(json) => match serde_json::from_slice::<Vec<ExistingEntry>>(&json) {
            Ok(list) => Some(list),
            Err(_) => {
                return error_response(
                    axum::http::StatusCode::BAD_REQUEST,
                    "bad_hubspot_json",
                    "確かめ用の HubSpot の記録の JSON が読めません。",
                );
            }
        },
    };

    let portal_id = crate::hubspot::deep_link::hubspot_portal_id();
    let size = bytes.len();
    // 数万行の計算で、ほかの要求を待たせない。大きいファイルを同時に持たないよう 1 本ずつ
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _turn = ONE.lock().await;
    let built = tokio::task::spawn_blocking(move || {
        build_response(&bytes, existing.as_deref(), &assign, &limits, &portal_id)
    })
    .await;
    let Ok(built) = built else {
        tracing::error!("list intake: worker failed ({size} bytes)");
        return error_response(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "failed",
            "計算の途中で失敗しました。もう一度やり直してください。",
        );
    };
    match built {
        Ok(response) => {
            // 中身は出さない。出すのは大きさと件数だけ。
            tracing::info!(
                "list intake: read {} bytes, {} rows (new {}, existing {}, needs_review {}), hubspot_source={:?}",
                size,
                response.counts.total,
                response.counts.new,
                response.counts.existing,
                response.counts.needs_review,
                response.hubspot_source
            );
            axum::Json(response).into_response()
        }
        Err(err) => {
            tracing::warn!(
                "list intake: rejected ({} bytes, kind={})",
                size,
                err.kind()
            );
            intake_error_response(&err)
        }
    }
}

fn intake_error_response(err: &IntakeError) -> axum::response::Response {
    let status = match err {
        IntakeError::TooLarge { .. } | IntakeError::TooManyRows { .. } => {
            axum::http::StatusCode::PAYLOAD_TOO_LARGE
        }
        _ => axum::http::StatusCode::BAD_REQUEST,
    };
    error_response(status, err.kind(), &err.message())
}

fn error_response(
    status: axum::http::StatusCode,
    error_kind: &str,
    message: &str,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        status,
        axum::Json(ListIntakeErrorResponse {
            error_kind: error_kind.to_string(),
            message: message.to_string(),
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
