//! コンサルKPI の夜の更新: 専用のスプレッドシートへの書き込み。
//!
//! 考え方は Python の `sheet_transaction.py` と同じで、途中で落ちても前の表を壊さない。
//!
//! 1. ロックのタブ (`_consulting_nightly_lock`) を作る。あれば、2 時間以内なら別の回が書いているので止める。
//!    古ければ途中で止まった回なので、その記録から元に戻してから止める (次の試しで書く)。
//! 2. 書く前に、書く表を全部読み直し、前回読んだ中身と同じかを確かめる (読んでから書くまでに誰かが変えていたら止める)。
//! 3. 1 枚ずつ: 段のタブ (`_consulting_stage_`) に新しい中身を書いて読み戻して確かめる → 今の表を控えのタブ
//!    (`_consulting_backup_`) に写す → **1 回の batchUpdate** で今の表を消して段から値を貼る (この 1 回は全部入るか
//!    全部入らないか) → 読み戻して確かめる → 段のタブを消す。
//! 4. 全部書けたら控えのタブとロックを消す。途中で失敗したら、書いた表を全部控えから戻す。
//!
//! Python との違い: 控えを 1 枚ずつ消さず、最後まで全部残す (途中で止まっても全部の表を前の夜に戻せる)。
//! その分、書いている間のセルは「今の表 + 書く表の控え + いちばん大きい段」まで増える (上限の 95% を超えるなら書かない)。
//! 大きい表を分けて貼る Python の工夫は入れていない (貼るのは Google の中の写しなので、送る量は増えない)。
//!
//! 値の書き方は今のシートにそろえる: 文字は文字のまま (`RAW`)。前回のシートで数として入っていた列は、
//! 数として読み戻せる値だけ数で書く。真偽の列は `TRUE` / `FALSE` の文字にそろえる (今のシートと同じ)。

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::Table;
use crate::handlers::portal_test::google::{GoogleError, GoogleSa, SHEETS_API};

pub const LOCK_TAB: &str = "_consulting_nightly_lock";
const STAGE: &str = "_consulting_stage_";
const BACKUP: &str = "_consulting_backup_";
/// スプレッドシート 1 つのセルの上限と、書かない線
pub const CELL_LIMIT: usize = 10_000_000;
const CELL_GUARD: f64 = 0.95;
/// 段に書くときの 1 回の大きさ (Python と同じ)
const PUT_ROWS: usize = 5_000;
const PUT_CHARS: usize = 1_500_000;
/// これより新しいロックは、別の回が書いているとみなす
const LOCK_FRESH_SECS: i64 = 2 * 3600;

/// C6 (AI の読み) が入るまで書かない表。AI なしの読みで上書きすると、AI の読みで入っていた行が減るため
pub const HELD_UNTIL_C6: [&str; 2] = ["CS_メール履歴", "CS_MTG実施日_メール由来"];

/// 真偽の列 (今のシートでは全部 `TRUE` / `FALSE` の文字)
pub const BOOL_COLS: [&str; 7] = [
    "is_active",
    "right_censored",
    "retired",
    "bulk",
    "has_transcript",
    "is_display_target",
    "to_retired",
];

#[derive(Debug)]
pub enum WriteError {
    /// Google への呼び出しの失敗。`uncertain` は、書き込みが入ったかどうか分からない失敗 (通信の切断・5xx)
    Google {
        label: String,
        kind: String,
        uncertain: bool,
    },
    /// 書かずに止めた (何も変えていない、または元に戻した)
    Stopped(String),
    /// 元に戻せなかった。控えのタブとロックは残してある (次の回が戻す)
    RollbackFailed(String),
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteError::Google { label, kind, .. } => write!(f, "{label} が失敗しました ({kind})"),
            WriteError::Stopped(m) => write!(f, "{m}"),
            WriteError::RollbackFailed(m) => write!(f, "元に戻せませんでした: {m}"),
        }
    }
}

impl std::error::Error for WriteError {}

/// シート 1 枚の枠
#[derive(Debug, Clone, PartialEq)]
pub struct SheetMeta {
    pub title: String,
    pub id: i64,
    pub rows: usize,
    pub cols: usize,
}

/// スプレッドシートの呼び出し (本物は [`GoogleSheets`]、テストは偽のシート)
#[allow(async_fn_in_trait)]
pub trait SheetApi {
    async fn sheets(&self) -> Result<Vec<SheetMeta>, WriteError>;
    /// 値を読む (UNFORMATTED_VALUE。見出しの行を含む)
    async fn read(&self, title: &str) -> Result<Vec<Vec<Value>>, WriteError>;
    /// `first_row` (1 始まり) から値を書く (RAW)
    async fn put(
        &self,
        title: &str,
        first_row: usize,
        rows: &[Vec<Value>],
    ) -> Result<(), WriteError>;
    /// batchUpdate (全部入るか全部入らないか)
    async fn batch(&self, requests: &[Value]) -> Result<Value, WriteError>;
}

// ------------------------------------------------------------------ 値の形

/// 読んだ値を表と「数が入っていた列」にする
pub fn to_table(values: &[Vec<Value>]) -> (Table, Vec<bool>) {
    let Some((head, rest)) = values.split_first() else {
        return (Table::default(), Vec::new());
    };
    let cols: Vec<String> = head.iter().map(|v| text(v).trim().to_string()).collect();
    let mut numeric = vec![false; cols.len()];
    let rows = rest
        .iter()
        .map(|r| {
            let mut out: Vec<String> = r.iter().map(text).collect();
            for (i, v) in r.iter().enumerate() {
                if v.is_number() && i < numeric.len() {
                    numeric[i] = true;
                }
            }
            out.resize(cols.len().max(out.len()), String::new());
            out
        })
        .collect();
    (Table { cols, rows }, numeric)
}

/// セルの値を文字にする (画面の読み方 `cell_text` と同じ)
pub fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// 書く値。数の列は数として読み戻せる値だけ数にする。真偽の列は大文字にそろえる
pub fn cells(t: &Table, numeric: &[bool]) -> Vec<Vec<Value>> {
    let bools: Vec<bool> = t
        .cols
        .iter()
        .map(|c| BOOL_COLS.contains(&c.as_str()))
        .collect();
    let mut out = Vec::with_capacity(t.rows.len() + 1);
    out.push(t.cols.iter().map(|c| Value::String(c.clone())).collect());
    for r in &t.rows {
        out.push(
            r.iter()
                .enumerate()
                .map(|(i, s)| {
                    if bools.get(i) == Some(&true) {
                        match s.to_ascii_lowercase().as_str() {
                            "true" => return Value::String("TRUE".into()),
                            "false" => return Value::String("FALSE".into()),
                            _ => {}
                        }
                    }
                    if numeric.get(i) == Some(&true) {
                        if let Some(n) = as_number(s) {
                            return n;
                        }
                    }
                    Value::String(s.clone())
                })
                .collect(),
        );
    }
    out
}

/// 数として書いて同じ文字に読み戻せるなら数
fn as_number(s: &str) -> Option<Value> {
    if s.is_empty() || s.len() > 15 {
        return None;
    }
    let v = if let Ok(i) = s.parse::<i64>() {
        json!(i)
    } else {
        let f: f64 = s.parse().ok()?;
        if !f.is_finite() {
            return None;
        }
        json!(f)
    };
    (text(&v) == s).then_some(v)
}

/// 中身の照合の値。末尾の空のセル・空の行は Google が返さないので数えない
pub fn digest(t: &Table) -> String {
    let mut h = Sha256::new();
    let mut line = |cells: &[String]| {
        let end = cells
            .iter()
            .rposition(|c| !c.is_empty())
            .map_or(0, |i| i + 1);
        for c in &cells[..end] {
            h.update(c.as_bytes());
            h.update([0x1f]);
        }
        h.update([0x1e]);
    };
    line(&t.cols);
    let last = t
        .rows
        .iter()
        .rposition(|r| r.iter().any(|c| !c.is_empty()))
        .map_or(0, |i| i + 1);
    for r in &t.rows[..last] {
        line(r);
    }
    format!("{:x}", h.finalize())
}

fn width(t: &Table) -> usize {
    t.rows
        .iter()
        .map(Vec::len)
        .chain([t.cols.len()])
        .max()
        .unwrap_or(1)
        .max(1)
}

// ------------------------------------------------------------------ 書く計画

/// 書く表 1 枚
#[derive(Debug, Clone)]
pub struct Planned {
    pub name: String,
    pub table: Table,
    /// 前回のシートで数が入っていた列
    pub numeric: Vec<bool>,
    /// 前回読んだときの中身の照合の値。None は前回その表が無かった (新しく作る)
    pub baseline: Option<String>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub written: Vec<(String, usize)>,
    /// 書いている間のセルの最大 (見積もり)
    pub peak_cells: usize,
    /// 入れ替えが入ったか分からない失敗を、読み直して確かめた回数
    pub settled: u32,
}

/// 書いた表の記録 (ロックのタブに書いて、途中で止まったときに戻せるようにする)
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
struct Step {
    name: String,
    /// 控えのタブの番号。None は新しく作った表 (戻すときは消す)
    backup: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct LockRecord {
    started_at: String,
    steps: Vec<Step>,
}

struct Tx<'a, A: SheetApi> {
    api: &'a A,
    ids: HashMap<String, SheetMeta>,
    lock_id: i64,
    record: LockRecord,
    next_id: i64,
}

fn grid(id: i64, rows: usize, cols: usize) -> Value {
    json!({"updateSheetProperties": {
        "properties": {"sheetId": id, "gridProperties": {"rowCount": rows.max(1), "columnCount": cols.max(1)}},
        "fields": "gridProperties.rowCount,gridProperties.columnCount"}})
}

fn range(id: i64, rows: usize, cols: usize) -> Value {
    json!({"sheetId": id, "startRowIndex": 0, "endRowIndex": rows.max(1),
           "startColumnIndex": 0, "endColumnIndex": cols.max(1)})
}

fn add(id: i64, title: &str, rows: usize, cols: usize) -> Value {
    json!({"addSheet": {"properties": {"sheetId": id, "title": title, "hidden": true,
        "gridProperties": {"rowCount": rows.max(1), "columnCount": cols.max(1)}}}})
}

fn delete(id: i64) -> Value {
    json!({"deleteSheet": {"sheetId": id}})
}

/// 今の表を消して、`from` の値を貼る (1 回の batchUpdate の中身)
fn replace(to: &SheetMeta, from: i64, rows: usize, cols: usize) -> Vec<Value> {
    vec![
        grid(to.id, rows.max(to.rows), cols.max(to.cols)),
        json!({"repeatCell": {"range": range(to.id, rows.max(to.rows), cols.max(to.cols)),
                               "cell": {}, "fields": "userEnteredValue"}}),
        json!({"copyPaste": {"source": range(from, rows, cols), "destination": range(to.id, rows, cols),
                              "pasteType": "PASTE_VALUES"}}),
        grid(to.id, rows, cols),
    ]
}

impl<'a, A: SheetApi> Tx<'a, A> {
    fn fresh_id(&mut self) -> i64 {
        loop {
            self.next_id += 1;
            if !self.ids.values().any(|m| m.id == self.next_id) {
                return self.next_id;
            }
        }
    }

    async fn reload(&mut self) -> Result<(), WriteError> {
        self.ids = self
            .api
            .sheets()
            .await?
            .into_iter()
            .map(|m| (m.title.clone(), m))
            .collect();
        Ok(())
    }

    async fn save_record(&self) -> Result<(), WriteError> {
        let body = serde_json::to_string(&self.record).expect("JSON");
        self.api
            .put(LOCK_TAB, 1, &[vec![Value::String(body)]])
            .await
    }

    async fn read_digest(&self, title: &str) -> Result<String, WriteError> {
        let v = self.api.read(title).await?;
        Ok(digest(&to_table(&v).0))
    }

    /// 段のタブに書いて読み戻す
    async fn stage(
        &mut self,
        p: &Planned,
        values: &[Vec<Value>],
        want: &str,
    ) -> Result<(i64, usize, usize), WriteError> {
        let (rows, cols) = (values.len(), width(&p.table));
        let title = format!("{STAGE}{}", p.name);
        if let Some(old) = self.ids.get(&title).map(|m| m.id) {
            self.api.batch(&[delete(old)]).await?;
        }
        let id = self.fresh_id();
        self.api.batch(&[add(id, &title, rows, cols)]).await?;
        self.reload().await?;
        let mut start = 0;
        while start < values.len() {
            let mut end = start;
            let mut chars = 0;
            while end < values.len() && end - start < PUT_ROWS {
                chars += values[end].iter().map(|v| text(v).len()).sum::<usize>();
                if chars > PUT_CHARS && end > start {
                    break;
                }
                end += 1;
            }
            self.api.put(&title, start + 1, &values[start..end]).await?;
            start = end;
        }
        if self.read_digest(&title).await? != want {
            return Err(WriteError::Stopped(format!(
                "{}: 段に書いた中身を読み戻すと違いました",
                p.name
            )));
        }
        Ok((id, rows, cols))
    }

    /// 1 枚を入れ替える
    async fn swap(&mut self, p: &Planned, report: &mut Report) -> Result<(), WriteError> {
        // 書く値 (真偽の大文字・数の列) で照合する
        let values = cells(&p.table, &p.numeric);
        let want = digest(&to_table(&values).0);
        let (stage, rows, cols) = self.stage(p, &values, &want).await?;
        drop(values);
        let target = self.ids.get(&p.name).cloned();
        let step = match &target {
            Some(t) => {
                let id = self.fresh_id();
                self.api
                    .batch(&[json!({"duplicateSheet": {"sourceSheetId": t.id, "newSheetId": id,
                        "newSheetName": format!("{BACKUP}{}", p.name), "insertSheetIndex": 0}}),
                        json!({"updateSheetProperties": {"properties": {"sheetId": id, "hidden": true},
                        "fields": "hidden"}})])
                    .await?;
                Step {
                    name: p.name.clone(),
                    backup: Some(id),
                }
            }
            None => Step {
                name: p.name.clone(),
                backup: None,
            },
        };
        self.record.steps.push(step);
        self.save_record().await?;
        let requests = match &target {
            Some(t) => replace(t, stage, rows, cols),
            None => {
                let id = self.fresh_id();
                let mut r = vec![
                    json!({"addSheet": {"properties": {"sheetId": id, "title": p.name,
                    "gridProperties": {"rowCount": rows, "columnCount": cols}}}}),
                ];
                r.push(json!({"copyPaste": {"source": range(stage, rows, cols),
                    "destination": range(id, rows, cols), "pasteType": "PASTE_VALUES"}}));
                r
            }
        };
        match self.api.batch(&requests).await {
            Ok(_) => {}
            Err(WriteError::Google {
                uncertain: true, ..
            }) => {
                // 入ったか分からない。読み直して決める (入っていなければ 1 回だけやり直す)
                report.settled += 1;
                self.reload().await?;
                let now = match self.ids.get(&p.name) {
                    Some(_) => Some(self.read_digest(&p.name).await?),
                    None => None,
                };
                if now.as_deref() != Some(want.as_str()) {
                    if now != p.baseline {
                        return Err(WriteError::Stopped(format!(
                            "{}: 入れ替えが途中かどうか分かりません",
                            p.name
                        )));
                    }
                    self.api.batch(&requests).await?;
                }
            }
            Err(e) => return Err(e),
        }
        self.reload().await?;
        if self.read_digest(&p.name).await? != want {
            return Err(WriteError::Stopped(format!(
                "{}: 入れ替えたあとに読み戻すと違いました",
                p.name
            )));
        }
        self.api.batch(&[delete(stage)]).await?;
        self.reload().await?;
        report.written.push((p.name.clone(), p.table.rows.len()));
        Ok(())
    }

    /// 書いた表を控えから戻し、段・控え・ロックを消す
    async fn rollback(&mut self) -> Result<(), WriteError> {
        self.reload().await?;
        for step in self.record.steps.clone().iter().rev() {
            let target = self.ids.get(&step.name).cloned();
            match (step.backup, target) {
                (Some(b), Some(t)) => {
                    let Some(bk) = self.ids.values().find(|m| m.id == b).cloned() else {
                        return Err(WriteError::RollbackFailed(format!(
                            "{} の控えのタブがありません",
                            step.name
                        )));
                    };
                    self.api.batch(&replace(&t, b, bk.rows, bk.cols)).await?;
                }
                (Some(_), None) => {
                    return Err(WriteError::RollbackFailed(format!(
                        "{} がありません",
                        step.name
                    )))
                }
                (None, Some(t)) => {
                    self.api.batch(&[delete(t.id)]).await?;
                }
                (None, None) => {}
            }
        }
        self.cleanup().await
    }

    /// 段・控え・ロックのタブを消す
    async fn cleanup(&mut self) -> Result<(), WriteError> {
        self.reload().await?;
        let ids: Vec<Value> = self
            .ids
            .values()
            .filter(|m| {
                m.title.starts_with(STAGE) || m.title.starts_with(BACKUP) || m.title == LOCK_TAB
            })
            .map(|m| delete(m.id))
            .collect();
        if !ids.is_empty() {
            self.api.batch(&ids).await?;
        }
        Ok(())
    }
}

/// 書く。`plan` の順に入れ替える (`CS_日次状態` を最後に置く)。失敗したら書いた表を戻す
pub async fn commit<A: SheetApi>(
    api: &A,
    plan: &[Planned],
    now: DateTime<Utc>,
) -> Result<Report, WriteError> {
    for p in plan {
        if !p.name.starts_with("CS_") {
            return Err(WriteError::Stopped(format!(
                "CS_ で始まらない表は書きません: {}",
                p.name
            )));
        }
        if HELD_UNTIL_C6.contains(&p.name.as_str()) {
            return Err(WriteError::Stopped(format!(
                "{} は AI の読み (C6) が入るまで書きません",
                p.name
            )));
        }
    }
    let mut tx = Tx {
        api,
        ids: HashMap::new(),
        lock_id: 0,
        record: LockRecord {
            started_at: now.to_rfc3339(),
            steps: Vec::new(),
        },
        next_id: (now.timestamp() % 1_000_000_000).max(1),
    };
    tx.reload().await?;
    // 1. ロック
    if tx.ids.contains_key(LOCK_TAB) {
        let raw = api.read(LOCK_TAB).await?;
        let rec: Option<LockRecord> = raw
            .first()
            .and_then(|r| r.first())
            .and_then(|v| serde_json::from_str(&text(v)).ok());
        // 記録が読めないロックは Python の夜の更新 (中身の無い隠しタブ。期限で消えない) などのもの。触らずに止める
        let Some(rec) = rec else {
            return Err(WriteError::Stopped(
                "ロックのタブがあります (HR_HR の記録ではありません。Python の夜の更新が書いているか、途中で止まっています)".into(),
            ));
        };
        let fresh = DateTime::parse_from_rfc3339(&rec.started_at)
            .is_ok_and(|t| (now - t.with_timezone(&Utc)).num_seconds() < LOCK_FRESH_SECS);
        if fresh {
            return Err(WriteError::Stopped(
                "別の回が書いています (ロックのタブがあります)".into(),
            ));
        }
        tx.record = rec;
        tx.rollback().await?;
        return Err(WriteError::Stopped(
            "前の回が途中で止まっていたので、書いた表を前の中身に戻しました。今回は書いていません"
                .into(),
        ));
    }
    tx.lock_id = tx.fresh_id();
    api.batch(&[add(tx.lock_id, LOCK_TAB, 1, 1)]).await?;
    tx.save_record().await?;
    let result = run(&mut tx, plan).await;
    match result {
        Ok(r) => match tx.cleanup().await {
            Ok(()) => Ok(r),
            // 書き終えたあとの片付けだけが失敗。表は新しい中身。ロックが残ると次の回が戻してしまうので知らせる
            Err(e) => Err(WriteError::RollbackFailed(format!(
                "書き終えましたが、控え・ロックのタブを消せませんでした ({e})。次の回の前に消してください"
            ))),
        },
        Err(e) => match tx.rollback().await {
            Ok(()) => Err(match e {
                WriteError::Stopped(m) => WriteError::Stopped(format!("{m} (書いた表は前の中身に戻しました)")),
                other => WriteError::Stopped(format!("{other} (書いた表は前の中身に戻しました)")),
            }),
            Err(r) => Err(WriteError::RollbackFailed(format!("{e} のあと {r}"))),
        },
    }
}

async fn run<A: SheetApi>(tx: &mut Tx<'_, A>, plan: &[Planned]) -> Result<Report, WriteError> {
    let mut report = Report::default();
    // 2. 読んでから書くまでに変わっていないか
    for p in plan {
        match (&p.baseline, tx.ids.contains_key(&p.name)) {
            (Some(b), true) => {
                if tx.read_digest(&p.name).await? != *b {
                    return Err(WriteError::Stopped(format!(
                        "{}: 読んだあとにシートが変わっています",
                        p.name
                    )));
                }
            }
            (None, false) => {}
            (Some(_), false) => {
                return Err(WriteError::Stopped(format!(
                    "{}: 読んだあとにタブが消えています",
                    p.name
                )))
            }
            (None, true) => {
                return Err(WriteError::Stopped(format!(
                    "{}: 読んだあとにタブができています",
                    p.name
                )))
            }
        }
    }
    // セルの上限
    let now: usize = tx.ids.values().map(|m| m.rows * m.cols).sum();
    let backups: usize = plan
        .iter()
        .filter_map(|p| tx.ids.get(&p.name))
        .map(|m| m.rows * m.cols)
        .sum();
    let stage = plan
        .iter()
        .map(|p| (p.table.rows.len() + 1) * width(&p.table))
        .max()
        .unwrap_or(0);
    let added: usize = plan
        .iter()
        .filter(|p| !tx.ids.contains_key(&p.name))
        .map(|p| (p.table.rows.len() + 1) * width(&p.table))
        .sum();
    report.peak_cells = now + backups + stage + added;
    if report.peak_cells as f64 > CELL_LIMIT as f64 * CELL_GUARD {
        return Err(WriteError::Stopped(format!(
            "書いている間のセルが上限の 95% を超えます (見積もり {} セル)",
            report.peak_cells
        )));
    }
    // 3. 1 枚ずつ
    for p in plan {
        tx.swap(p, &mut report).await?;
    }
    Ok(report)
}

// ------------------------------------------------------------------ 本物のシート

/// 1 回に読む行の数。`CS_日次状態` は 1 行が約 4 万字なので少なくする
fn read_step(title: &str) -> usize {
    if title == super::state::STATE_TABLE {
        100
    } else {
        5_000
    }
}

/// Google のスプレッドシート
pub struct GoogleSheets {
    sa: GoogleSa,
    id: String,
    /// 呼び出しの間隔 (Python と同じ 1.1 秒)
    gap: Duration,
    last: tokio::sync::Mutex<Option<std::time::Instant>>,
}

impl GoogleSheets {
    pub fn new(sa: GoogleSa, spreadsheet_id: String) -> Self {
        Self {
            sa,
            id: spreadsheet_id,
            gap: Duration::from_millis(1_100),
            last: tokio::sync::Mutex::new(None),
        }
    }

    async fn pace(&self) {
        let mut g = self.last.lock().await;
        if let Some(t) = *g {
            let since = t.elapsed();
            if since < self.gap {
                tokio::time::sleep(self.gap - since).await;
            }
        }
        *g = Some(std::time::Instant::now());
    }

    /// 429 は 65 秒待つ (Python と同じ)。読み取りは 409・5xx・通信の失敗もやり直す。書き込みの 5xx・通信の失敗は
    /// 入ったか分からないので、やり直さずに `uncertain` で返す (呼ぶ側が読み直して決める)
    async fn call<F, Fut>(&self, label: &str, write: bool, f: F) -> Result<Value, WriteError>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = Result<Value, GoogleError>>,
    {
        let mut last = GoogleError::Network;
        for attempt in 0..6u64 {
            self.pace().await;
            match f().await {
                Ok(v) => return Ok(v),
                Err(e @ GoogleError::Status(429)) if attempt < 5 => {
                    last = e;
                    tokio::time::sleep(Duration::from_secs(65)).await;
                    continue;
                }
                // 409 (ABORTED) は Google が一時的に断ったもの。読み取りはやり直す
                Err(e @ GoogleError::Status(s))
                    if (s >= 500 || s == 409) && !write && attempt < 5 =>
                {
                    last = e
                }
                Err(e @ GoogleError::Network) if !write && attempt < 5 => last = e,
                Err(e) => {
                    last = e;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_secs(3 * (attempt + 1))).await;
        }
        let uncertain =
            write && matches!(last, GoogleError::Network | GoogleError::Status(500..=599));
        Err(WriteError::Google {
            label: label.to_string(),
            kind: match last {
                GoogleError::Status(s) => format!("http_{s}"),
                GoogleError::Network => "network".into(),
                GoogleError::Token => "token".into(),
            },
            uncertain,
        })
    }
}

impl SheetApi for GoogleSheets {
    async fn sheets(&self) -> Result<Vec<SheetMeta>, WriteError> {
        let url = format!("{SHEETS_API}/{}", self.id);
        let v = self
            .call("シートの一覧", false, || {
                self.sa.get(
                    &url,
                    &[("fields", "sheets.properties(sheetId,title,gridProperties)")],
                )
            })
            .await?;
        Ok(v.get("sheets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let p = s.get("properties")?;
                Some(SheetMeta {
                    title: p.get("title")?.as_str()?.to_string(),
                    id: p.get("sheetId")?.as_i64()?,
                    rows: p.pointer("/gridProperties/rowCount")?.as_u64()? as usize,
                    cols: p.pointer("/gridProperties/columnCount")?.as_u64()? as usize,
                })
            })
            .collect())
    }

    /// 行のかたまりに分けて読む (1 回の呼び出しは 30 秒で打ち切られる。40MB 近い `CS_日次状態` を 1 回で読むと
    /// Google が遅いときに間に合わない)。表の行数を先に読み、その中だけを頼む。途中の空の行は Google が
    /// 返さないので、かたまりの大きさまで空の行で埋める
    async fn read(&self, title: &str) -> Result<Vec<Vec<Value>>, WriteError> {
        let label = format!("{title} の読み取り");
        let Some(total) = self
            .sheets()
            .await?
            .into_iter()
            .find(|m| m.title == title)
            .map(|m| m.rows)
        else {
            return Err(WriteError::Google {
                label,
                kind: "no_sheet".into(),
                uncertain: false,
            });
        };
        let step = read_step(title);
        let q = format!("'{}'", title.replace('\'', "''"));
        let mut out: Vec<Vec<Value>> = Vec::new();
        let mut first = 1usize;
        while first <= total {
            let last = (first + step - 1).min(total);
            let range = format!("{q}!{first}:{last}");
            let url = format!(
                "{SHEETS_API}/{}/values/{}",
                self.id,
                urlencoding::encode(&range)
            );
            let v = self
                .call(&label, false, || {
                    self.sa.get(
                        &url,
                        &[
                            ("majorDimension", "ROWS"),
                            ("valueRenderOption", "UNFORMATTED_VALUE"),
                            ("dateTimeRenderOption", "FORMATTED_STRING"),
                        ],
                    )
                })
                .await?;
            if let Some(Value::Array(rows)) = v.get("values") {
                out.extend(
                    rows.iter()
                        .map(|r| r.as_array().cloned().unwrap_or_default()),
                );
            }
            out.resize(last, Vec::new());
            first = last + 1;
        }
        while out.last().is_some_and(|r| r.is_empty()) {
            out.pop();
        }
        Ok(out)
    }

    async fn put(
        &self,
        title: &str,
        first_row: usize,
        rows: &[Vec<Value>],
    ) -> Result<(), WriteError> {
        let r = format!("'{}'!A{first_row}", title.replace('\'', "''"));
        let url = format!(
            "{SHEETS_API}/{}/values/{}",
            self.id,
            urlencoding::encode(&r)
        );
        let body = json!({ "values": rows });
        self.call(&format!("{title} の書き込み"), true, || {
            self.sa.put(&url, &[("valueInputOption", "RAW")], &body)
        })
        .await?;
        Ok(())
    }

    async fn batch(&self, requests: &[Value]) -> Result<Value, WriteError> {
        let url = format!("{SHEETS_API}/{}:batchUpdate", self.id);
        let body = json!({ "requests": requests });
        self.call("シートの更新", true, || {
            self.sa.post(&url, &[], &body)
        })
        .await
    }
}

/// 書く表の前回の中身 (読んだ値から作る)
pub struct Read {
    pub table: Table,
    pub numeric: Vec<bool>,
    pub digest: String,
}

/// `CS_` で始まるタブを全部読む (1 枚ずつ。読んだ値はすぐ表にして捨てる)
pub async fn read_all<A: SheetApi>(
    api: &A,
    want: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, Read>, WriteError> {
    let mut out = BTreeMap::new();
    for m in api.sheets().await? {
        if !m.title.starts_with("CS_") || !want(&m.title) {
            continue;
        }
        let v = api.read(&m.title).await?;
        let (table, numeric) = to_table(&v);
        drop(v);
        let digest = digest(&table);
        out.insert(
            m.title,
            Read {
                table,
                numeric,
                digest,
            },
        );
    }
    Ok(out)
}

#[cfg(test)]
pub mod fake {
    //! 偽のシート (書き込みの段のテスト用)
    use super::*;
    use std::cell::RefCell;

    #[derive(Clone, Debug)]
    pub struct Tab {
        pub id: i64,
        pub rows: usize,
        pub cols: usize,
        pub values: Vec<Vec<Value>>,
    }

    #[derive(Default)]
    pub struct Fake {
        pub tabs: RefCell<BTreeMap<String, Tab>>,
        /// 何回目の batch を失敗させるか (1 始まり)。`applied` なら入れてから失敗を返す
        /// `(何回目, 入れてから失敗するか, 入ったか分からない失敗か)`
        pub fail_batch: RefCell<Option<(usize, bool, bool)>>,
        pub batches: RefCell<usize>,
        /// 読むたびに呼ぶ (読んでから書くまでに変わったことにするため)
        pub on_read: RefCell<Option<Box<dyn Fn(&mut BTreeMap<String, Tab>)>>>,
    }

    impl Fake {
        pub fn with(tabs: &[(&str, Vec<Vec<Value>>)]) -> Self {
            let f = Fake::default();
            for (i, (n, v)) in tabs.iter().enumerate() {
                let cols = v.iter().map(Vec::len).max().unwrap_or(1);
                f.tabs.borrow_mut().insert(
                    n.to_string(),
                    Tab {
                        id: 100 + i as i64,
                        rows: v.len().max(1),
                        cols,
                        values: v.clone(),
                    },
                );
            }
            f
        }

        pub fn values(&self, n: &str) -> Vec<Vec<Value>> {
            trimmed(&self.tabs.borrow()[n].values)
        }
    }

    fn trimmed(v: &[Vec<Value>]) -> Vec<Vec<Value>> {
        let mut out: Vec<Vec<Value>> = v
            .iter()
            .map(|r| {
                let end = r
                    .iter()
                    .rposition(|c| !(c.is_null() || c.as_str() == Some("")))
                    .map_or(0, |i| i + 1);
                r[..end].to_vec()
            })
            .collect();
        while out.last().is_some_and(Vec::is_empty) {
            out.pop();
        }
        out
    }

    fn by_id(t: &mut BTreeMap<String, Tab>, id: i64) -> Option<&mut Tab> {
        t.values_mut().find(|x| x.id == id)
    }

    fn rect(r: &Value) -> (i64, usize, usize) {
        (
            r["sheetId"].as_i64().unwrap(),
            r["endRowIndex"].as_u64().unwrap() as usize,
            r["endColumnIndex"].as_u64().unwrap() as usize,
        )
    }

    fn apply(t: &mut BTreeMap<String, Tab>, req: &Value) -> Result<(), String> {
        if let Some(a) = req.get("addSheet") {
            let p = &a["properties"];
            let title = p["title"].as_str().unwrap().to_string();
            if t.contains_key(&title) {
                return Err("同じ名前".into());
            }
            t.insert(
                title,
                Tab {
                    id: p["sheetId"].as_i64().unwrap(),
                    rows: p
                        .pointer("/gridProperties/rowCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(1000) as usize,
                    cols: p
                        .pointer("/gridProperties/columnCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(26) as usize,
                    values: Vec::new(),
                },
            );
        } else if let Some(d) = req.get("deleteSheet") {
            let id = d["sheetId"].as_i64().unwrap();
            let k = t
                .iter()
                .find(|(_, x)| x.id == id)
                .map(|(k, _)| k.clone())
                .ok_or("無いタブ")?;
            t.remove(&k);
        } else if let Some(d) = req.get("duplicateSheet") {
            let src = by_id(t, d["sourceSheetId"].as_i64().unwrap())
                .ok_or("無いタブ")?
                .clone();
            let name = d["newSheetName"].as_str().unwrap().to_string();
            t.insert(
                name,
                Tab {
                    id: d["newSheetId"].as_i64().unwrap(),
                    ..src
                },
            );
        } else if let Some(u) = req.get("updateSheetProperties") {
            let p = &u["properties"];
            let tab = by_id(t, p["sheetId"].as_i64().unwrap()).ok_or("無いタブ")?;
            if let Some(g) = p.get("gridProperties") {
                tab.rows = g["rowCount"].as_u64().unwrap() as usize;
                tab.cols = g["columnCount"].as_u64().unwrap() as usize;
                tab.values.truncate(tab.rows);
                for r in tab.values.iter_mut() {
                    r.truncate(tab.cols);
                }
            }
        } else if let Some(c) = req.get("repeatCell") {
            let (id, rows, cols) = rect(&c["range"]);
            let tab = by_id(t, id).ok_or("無いタブ")?;
            for r in tab.values.iter_mut().take(rows) {
                for c in r.iter_mut().take(cols) {
                    *c = Value::Null;
                }
            }
        } else if let Some(c) = req.get("copyPaste") {
            let (sid, rows, cols) = rect(&c["source"]);
            let (did, drows, dcols) = rect(&c["destination"]);
            let src = by_id(t, sid).ok_or("無いタブ")?.values.clone();
            let dst = by_id(t, did).ok_or("無いタブ")?;
            if drows > dst.rows || dcols > dst.cols {
                return Err("枠の外".into());
            }
            let mut v = dst.values.clone();
            v.resize(rows.max(v.len()), Vec::new());
            for (i, row) in v.iter_mut().enumerate().take(rows) {
                row.resize(cols.max(row.len()), Value::Null);
                for (j, cell) in row.iter_mut().enumerate().take(cols) {
                    *cell = src
                        .get(i)
                        .and_then(|r| r.get(j))
                        .cloned()
                        .unwrap_or(Value::Null);
                }
            }
            dst.values = v;
        } else {
            return Err(format!("知らない更新: {req}"));
        }
        Ok(())
    }

    impl SheetApi for Fake {
        async fn sheets(&self) -> Result<Vec<SheetMeta>, WriteError> {
            Ok(self
                .tabs
                .borrow()
                .iter()
                .map(|(k, t)| SheetMeta {
                    title: k.clone(),
                    id: t.id,
                    rows: t.rows,
                    cols: t.cols,
                })
                .collect())
        }

        async fn read(&self, title: &str) -> Result<Vec<Vec<Value>>, WriteError> {
            if let Some(f) = self.on_read.borrow().as_ref() {
                f(&mut self.tabs.borrow_mut());
            }
            let t = self.tabs.borrow();
            let tab = t
                .get(title)
                .ok_or_else(|| WriteError::Stopped("無い".into()))?;
            Ok(trimmed(&tab.values))
        }

        async fn put(
            &self,
            title: &str,
            first_row: usize,
            rows: &[Vec<Value>],
        ) -> Result<(), WriteError> {
            let mut t = self.tabs.borrow_mut();
            let tab = t
                .get_mut(title)
                .ok_or_else(|| WriteError::Stopped("無い".into()))?;
            for (i, r) in rows.iter().enumerate() {
                let at = first_row - 1 + i;
                if at >= tab.rows || r.len() > tab.cols {
                    return Err(WriteError::Stopped("枠の外".into()));
                }
                if tab.values.len() <= at {
                    tab.values.resize(at + 1, Vec::new());
                }
                tab.values[at] = r.clone();
            }
            Ok(())
        }

        async fn batch(&self, requests: &[Value]) -> Result<Value, WriteError> {
            *self.batches.borrow_mut() += 1;
            let n = *self.batches.borrow();
            let fail = *self.fail_batch.borrow();
            let mut copy = self.tabs.borrow().clone();
            for r in requests {
                apply(&mut copy, r).map_err(WriteError::Stopped)?;
            }
            match fail {
                Some((at, applied, uncertain)) if at == n => {
                    if applied {
                        *self.tabs.borrow_mut() = copy;
                    }
                    Err(WriteError::Google {
                        label: "偽の失敗".into(),
                        kind: "network".into(),
                        uncertain,
                    })
                }
                _ => {
                    *self.tabs.borrow_mut() = copy;
                    Ok(json!({}))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;

    fn v(rows: &[&[&str]]) -> Vec<Vec<Value>> {
        rows.iter()
            .map(|r| r.iter().map(|c| json!(c)).collect())
            .collect()
    }

    fn plan_for(f: &Fake, name: &str, rows: &[&[&str]]) -> Planned {
        let (table, numeric) = match f.tabs.borrow().get(name) {
            Some(t) => to_table(&t.values),
            None => (Table::default(), Vec::new()),
        };
        let baseline = f.tabs.borrow().contains_key(name).then(|| digest(&table));
        let (new, _) = to_table(&v(rows));
        Planned {
            name: name.into(),
            table: new,
            numeric,
            baseline,
        }
    }

    fn base() -> Fake {
        Fake::with(&[
            (
                "CS_取引",
                vec![
                    vec![json!("deal_id"), json!("amount"), json!("is_active")],
                    vec![json!("1"), json!(100), json!("TRUE")],
                    vec![json!("2"), json!(200), json!("FALSE")],
                ],
            ),
            ("CS_日次状態", v(&[&["part"], &["old"]])),
            ("他のタブ", v(&[&["x"]])),
        ])
    }

    fn now() -> DateTime<Utc> {
        "2026-12-24T17:00:00Z".parse().unwrap()
    }

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn 書き替えると数の列は数で真偽は大文字になり余りのタブは残らない() {
        let f = base();
        let plan = vec![
            plan_for(
                &f,
                "CS_取引",
                &[
                    &["deal_id", "amount", "is_active"],
                    &["1", "150", "true"],
                    &["3", "x", "False"],
                ],
            ),
            plan_for(&f, "CS_日次状態", &[&["part"], &["new"]]),
        ];
        let r = block(commit(&f, &plan, now())).unwrap();
        assert_eq!(r.written.len(), 2);
        assert_eq!(
            f.values("CS_取引"),
            vec![
                vec![json!("deal_id"), json!("amount"), json!("is_active")],
                vec![json!("1"), json!(150), json!("TRUE")],
                vec![json!("3"), json!("x"), json!("FALSE")],
            ]
        );
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["new"]]));
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    #[test]
    fn 途中で失敗したら書いた表を前の中身に戻す() {
        let f = base();
        let before = f.values("CS_取引");
        let plan = vec![
            plan_for(
                &f,
                "CS_取引",
                &[&["deal_id", "amount", "is_active"], &["9", "1", "TRUE"]],
            ),
            plan_for(&f, "CS_日次状態", &[&["part"], &["new"]]),
        ];
        // 2 枚目の入れ替え (add・delete・duplicate・replace のあと) で入らずに失敗させる
        *f.fail_batch.borrow_mut() = Some((8, false, false));
        let e = block(commit(&f, &plan, now())).unwrap_err();
        assert!(matches!(e, WriteError::Stopped(_)), "{e}");
        assert_eq!(f.values("CS_取引"), before);
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["old"]]));
        assert!(f
            .tabs
            .borrow()
            .keys()
            .all(|k| k.starts_with("CS_") || k == "他のタブ"));
    }

    #[test]
    fn 入ったか分からない失敗は読み直して続ける() {
        let f = base();
        let plan = vec![plan_for(&f, "CS_日次状態", &[&["part"], &["new"]])];
        // add(lock)=1, add(stage)=2, duplicate=3, replace=4 を入れたうえで失敗にする
        *f.fail_batch.borrow_mut() = Some((4, true, true));
        let r = block(commit(&f, &plan, now())).unwrap();
        assert_eq!(r.settled, 1);
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["new"]]));
    }

    #[test]
    fn 読んだあとに変わっていたら何も書かない() {
        let f = base();
        let plan = vec![plan_for(&f, "CS_日次状態", &[&["part"], &["new"]])];
        *f.on_read.borrow_mut() = Some(Box::new(|t| {
            if let Some(x) = t.get_mut("CS_日次状態") {
                x.values = vec![vec![json!("part")], vec![json!("other")]];
            }
        }));
        let e = block(commit(&f, &plan, now())).unwrap_err();
        assert!(e.to_string().contains("変わっています"), "{e}");
        *f.on_read.borrow_mut() = None;
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["other"]]));
        assert!(!f.tabs.borrow().contains_key(LOCK_TAB));
    }

    #[test]
    fn 新しいロックがあれば止め古いロックは戻してから止める() {
        let f = base();
        // 途中で止まった回: CS_日次状態 を書き替えたが、控えとロックが残っている
        let started = now() - chrono::Duration::hours(1);
        {
            let mut t = f.tabs.borrow_mut();
            let mut bk = t["CS_日次状態"].clone();
            bk.id = 900;
            t.insert(format!("{BACKUP}CS_日次状態"), bk);
            t.get_mut("CS_日次状態").unwrap().values = v(&[&["part"], &["half"]]);
            let rec = json!({"started_at": started.to_rfc3339(),
                             "steps": [{"name": "CS_日次状態", "backup": 900}]});
            t.insert(
                LOCK_TAB.into(),
                fake::Tab {
                    id: 901,
                    rows: 1,
                    cols: 1,
                    values: vec![vec![json!(rec.to_string())]],
                },
            );
        }
        let plan = vec![plan_for(&f, "CS_日次状態", &[&["part"], &["new"]])];
        // 2 時間以内なら別の回が書いているとみなして触らない
        let e = block(commit(&f, &plan, now())).unwrap_err();
        assert!(e.to_string().contains("別の回"), "{e}");
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["half"]]));
        // 古ければ控えから戻して止める (今回は書かない)
        let e = block(commit(&f, &plan, now() + chrono::Duration::hours(2))).unwrap_err();
        assert!(e.to_string().contains("戻しました"), "{e}");
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["old"]]));
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    #[test]
    fn 記録の無いロックは触らずに止める() {
        let f = base();
        f.tabs.borrow_mut().insert(
            LOCK_TAB.into(),
            fake::Tab {
                id: 901,
                rows: 1,
                cols: 1,
                values: Vec::new(),
            },
        );
        f.tabs.borrow_mut().insert(
            format!("{BACKUP}CS_取引"),
            fake::Tab {
                id: 902,
                rows: 1,
                cols: 1,
                values: Vec::new(),
            },
        );
        let plan = vec![plan_for(&f, "CS_日次状態", &[&["part"], &["new"]])];
        let e = block(commit(&f, &plan, now() + chrono::Duration::days(3))).unwrap_err();
        assert!(e.to_string().contains("HR_HR の記録ではありません"), "{e}");
        assert!(f.tabs.borrow().contains_key(LOCK_TAB));
        assert!(f.tabs.borrow().contains_key(&format!("{BACKUP}CS_取引")));
        assert_eq!(*f.batches.borrow(), 0);
    }

    #[test]
    fn c6_までの表と_cs_以外は書かない() {
        let f = base();
        for name in ["CS_メール履歴", "他のタブ"] {
            let plan = vec![plan_for(&f, name, &[&["a"], &["b"]])];
            assert!(block(commit(&f, &plan, now())).is_err());
        }
        assert!(!f.tabs.borrow().contains_key(LOCK_TAB));
    }
}
