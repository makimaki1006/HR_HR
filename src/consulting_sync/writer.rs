//! コンサルKPI の夜の更新: 専用のスプレッドシートへの書き込み。
//!
//! 考え方は Python の `sheet_transaction.py` と同じで、途中で落ちても前の表を壊さない。
//!
//! 1. ロックのタブ (`_consulting_nightly_lock`) を、記録を書いた状態で作る (1 回の batchUpdate。中身の無いロックを
//!    残さない)。記録には起動ごとの印と最後の更新の時刻を入れ、書いている間は表ごとに更新する。
//!    既にあれば: 記録の読めないロック (Python の夜の更新) は触らずに止める。別の起動のもので 30 分以内に更新が
//!    あれば、書いている途中とみなして止める。それ以外 (この起動の残り・長く更新の無いもの) は途中で止まった回
//!    なので、記録から元に戻してから止める (書き終えた印があれば、控えとロックを消すだけ)。
//!    起動したときにも時刻・曜日によらず同じ見直しをする ([`recover`])。
//! 2. 書く前に、書く表を全部読み直し、前回読んだ中身と同じかを確かめる (読んでから書くまでに誰かが変えていたら止める)。
//! 3. 1 枚ずつ: 段のタブ (`_consulting_stage_`) に新しい中身を書いて読み戻して確かめる → 今の表を控えのタブ
//!    (`_consulting_backup_`) に写す → **1 回の batchUpdate** で今の表を消して段から値を貼る (この 1 回は全部入るか
//!    全部入らないか) → 読み戻して確かめる → 段のタブを消す。
//!    - `CS_日次状態` (4,000 万字を超える) は、写さずに名前の付け替えで入れ替える。前の表を控えの名前にして隠し、
//!      段のタブを表の名前にする (Python の `swap_by_rename`。複製を Google が毎回 500 で断った)。
//!    - 300 万字を超える表は、行の束に分けて 1 つずつ貼る (Python の `sliced_copies`。大きな一括の写しを Google が
//!      500 で断った)。全部入るか全部入らないかではなくなるが、途中で止まれば控えから同じ分け方で戻す。
//! 4. 全部書けたら書き終えた印を残し、控えのタブとロックを消す。消した応答が失われても、タブの一覧を読み直して
//!    決める (3 回まで)。途中で失敗したら、書いた表を全部控えから戻す。
//!
//! Python との違い: 控えを 1 枚ずつ消さず、最後まで全部残す (途中で止まっても全部の表を前の夜に戻せる)。
//! その分、書いている間のセルは「今の表 + 書く表の控え + いちばん大きい段」まで増える (上限の 95% を超えるなら書かない)。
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
/// 別の起動のロックが、これより長く更新されていなければ、途中で止まった回とみなす
/// (書いている間は表ごとに更新する。いちばん長い表を書くのに約 10 分)
const LOCK_STALE_SECS: i64 = 30 * 60;
/// これを超える表は行の束に分けて貼る (1 回で大きく写すと Google が 500 で断った。Python の `BIG_TAB_CHARS`)
const BIG_TAB_CHARS: usize = 3_000_000;
/// 1 回に貼る行の束の目安の字数 (Python の `SLICE_CHARS`)
const SLICE_CHARS: f64 = 400_000.0;
/// 片付けをやり直す回数と間
const CLEANUP_TRIES: u32 = 3;
/// 残りを受け持つとき、ロックに自分の印を書いてから読み直すまで待つ長さ (同じ時に受け持とうとした別の起動の書き込みを見るため)
#[cfg(not(test))]
const TAKEOVER_SETTLE: Duration = Duration::from_secs(5);
#[cfg(test)]
const TAKEOVER_SETTLE: Duration = Duration::from_millis(1);
#[cfg(not(test))]
const CLEANUP_WAIT: Duration = Duration::from_secs(2);
#[cfg(test)]
const CLEANUP_WAIT: Duration = Duration::from_millis(1);

/// AI の夜 (`CONSULTING_NIGHTLY_AI=1` で MiniMax の鍵がある夜) だけ書く表。AI を使わない夜の読みで上書きすると、
/// AI の読みで入っていた行が減る・新しい分が入らないため、AI を使わない夜は作るが書かない (`nightly::build` が決める)。
/// 書く順もこの並び (`CS_メタ`・`CS_日次状態` の前)
pub const AI_NIGHT_TABLES: [&str; 3] = ["CS_メール履歴", "CS_MTG実施日_メール由来", "CS_通話要約"];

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
    /// 別の起動が残りの片付け (戻し) を受け持った。この起動は手を引いた
    Taken,
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteError::Google { label, kind, .. } => write!(f, "{label} が失敗しました ({kind})"),
            WriteError::Stopped(m) => write!(f, "{m}"),
            WriteError::RollbackFailed(m) => write!(f, "元に戻せませんでした: {m}"),
            WriteError::Taken => write!(f, "別の起動が残りを片付けています"),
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
    /// 前回の中身の字数 (分けて貼るかを、前と新しい方の大きいほうで決める。戻すときに前の中身を貼るため)
    pub prev_chars: usize,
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
    /// 名前の付け替えで入れ替えた (控えは前の表そのもの。戻すときは名前を戻す)
    #[serde(default)]
    renamed: bool,
    /// 行の束に分けて貼った (戻すときも同じ大きさで分ける)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slice_rows: Option<usize>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct LockRecord {
    started_at: String,
    /// ロックを作った起動の印 (デプロイで新旧の起動が重なる間を見分ける)
    #[serde(default)]
    boot: String,
    /// 最後にロックを更新した時刻 (書いている間は表ごとに進める)
    #[serde(default)]
    updated_at: String,
    /// 全部の表を書き終えた (残っていても戻さず、控えとロックを消すだけ)
    #[serde(default)]
    done: bool,
    steps: Vec<Step>,
}

/// この起動の印 (プロセスごとに 1 つ)
pub fn boot_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{:x}-{:x}", std::process::id(), nanos)
    })
}

struct Tx<'a, A: SheetApi> {
    api: &'a A,
    /// この起動の印 (試験では起動ごとに変える)
    boot: String,
    ids: HashMap<String, SheetMeta>,
    lock_id: i64,
    record: LockRecord,
    next_id: i64,
    /// 分けて貼る線と 1 束の目安 (テストで小さくする)
    big_chars: usize,
    slice_chars: f64,
    /// 受け持つときに印を書いてから読み直すまで待つ長さ (試験で本番と同じ長さにする)
    settle: Duration,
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

/// 名前と隠すかを変える
fn rename(id: i64, title: &str, hidden: bool) -> Value {
    json!({"updateSheetProperties": {"properties": {"sheetId": id, "title": title, "hidden": hidden},
        "fields": "title,hidden"}})
}

fn clear(id: i64, rows: usize, cols: usize) -> Value {
    json!({"repeatCell": {"range": range(id, rows, cols), "cell": {}, "fields": "userEnteredValue"}})
}

/// `from` の行 `start..end` を `to` の同じ行に貼る
fn copy_rows(from: i64, to: i64, start: usize, end: usize, cols: usize) -> Value {
    let r = |id: i64| {
        json!({"sheetId": id, "startRowIndex": start, "endRowIndex": end.max(start + 1),
               "startColumnIndex": 0, "endColumnIndex": cols.max(1)})
    };
    json!({"copyPaste": {"source": r(from), "destination": r(to), "pasteType": "PASTE_VALUES"}})
}

/// 今の表を消して、`from` の値を貼る (1 回の batchUpdate の中身)
fn replace(to: &SheetMeta, from: i64, rows: usize, cols: usize) -> Vec<Value> {
    vec![
        grid(to.id, rows.max(to.rows), cols.max(to.cols)),
        clear(to.id, rows.max(to.rows), cols.max(to.cols)),
        copy_rows(from, to.id, 0, rows, cols),
        grid(to.id, rows, cols),
    ]
}

fn lock_requests(id: i64, body: &str) -> Vec<Value> {
    vec![
        add(id, LOCK_TAB, 1, 1),
        json!({"updateCells": {"start": {"sheetId": id, "rowIndex": 0, "columnIndex": 0},
            "rows": [{"values": [{"userEnteredValue": {"stringValue": body}}]}],
            "fields": "userEnteredValue"}}),
    ]
}

fn uncertain(e: &WriteError) -> bool {
    matches!(
        e,
        WriteError::Google {
            uncertain: true,
            ..
        }
    )
}

/// 残っていたロック
enum Found {
    None,
    /// 記録の読めないロック (Python の夜の更新など)。触らない
    Foreign,
    /// 別の起動が今書いている (最後の更新が新しい)
    Busy,
    /// 途中で止まった回 (この起動のもの・長く更新されていないもの)
    Leftover(LockRecord),
}

impl<'a, A: SheetApi> Tx<'a, A> {
    fn new(api: &'a A, now: DateTime<Utc>) -> Self {
        Tx {
            api,
            boot: boot_id().to_string(),
            ids: HashMap::new(),
            lock_id: 0,
            record: LockRecord {
                started_at: now.to_rfc3339(),
                boot: boot_id().to_string(),
                updated_at: now.to_rfc3339(),
                done: false,
                steps: Vec::new(),
            },
            next_id: (now.timestamp() % 1_000_000_000).max(1),
            big_chars: BIG_TAB_CHARS,
            slice_chars: SLICE_CHARS,
            settle: TAKEOVER_SETTLE,
        }
    }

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

    fn by_id(&self, id: i64) -> Option<SheetMeta> {
        self.ids.values().find(|m| m.id == id).cloned()
    }

    /// 記録を書く (書くたびに更新の時刻を進める)。同じ値を書くだけなので、入ったか分からなければ 1 回書き直す
    async fn save_record(&mut self) -> Result<(), WriteError> {
        self.record.updated_at = Utc::now().to_rfc3339();
        let body = serde_json::to_string(&self.record).expect("JSON");
        let row = [vec![Value::String(body)]];
        match self.api.put(LOCK_TAB, 1, &row).await {
            Err(e) if uncertain(&e) => self.api.put(LOCK_TAB, 1, &row).await,
            r => r,
        }
    }

    /// 同じ結果になる更新 (大きさ・消す・貼る)。入ったか分からなければ 1 回やり直す
    async fn idem(&self, requests: &[Value]) -> Result<(), WriteError> {
        match self.api.batch(requests).await {
            Ok(_) => Ok(()),
            Err(e) if uncertain(&e) => self.api.batch(requests).await.map(|_| ()),
            Err(e) => Err(e),
        }
    }

    async fn read_digest(&self, title: &str) -> Result<String, WriteError> {
        let v = self.api.read(title).await?;
        Ok(digest(&to_table(&v).0))
    }

    /// 残っているロックを調べる
    async fn inspect(&mut self, now: DateTime<Utc>) -> Result<Found, WriteError> {
        if !self.ids.contains_key(LOCK_TAB) {
            return Ok(Found::None);
        }
        let raw = self.api.read(LOCK_TAB).await?;
        let rec: Option<LockRecord> = raw
            .first()
            .and_then(|r| r.first())
            .and_then(|v| serde_json::from_str(&text(v)).ok());
        let Some(rec) = rec else {
            return Ok(Found::Foreign);
        };
        if rec.boot == self.boot {
            // この起動の前の回の残り (書く回は 1 本ずつなので、今書いている回ではない)
            return Ok(Found::Leftover(rec));
        }
        let last = if rec.updated_at.is_empty() {
            &rec.started_at
        } else {
            &rec.updated_at
        };
        let stale = DateTime::parse_from_rfc3339(last).map_or(true, |t| {
            (now - t.with_timezone(&Utc)).num_seconds() >= LOCK_STALE_SECS
        });
        Ok(if stale {
            Found::Leftover(rec)
        } else {
            Found::Busy
        })
    }

    /// 途中で止まった回の残りを受け持つ。ロックに自分の印と時刻を書き、少し待ってから読み直す。
    /// 自分の印でなければ (同じ時に別の起動も受け持とうとした) 手を引く
    async fn take_over(&mut self, rec: LockRecord) -> Result<(), WriteError> {
        self.record = rec;
        self.record.boot = self.boot.clone();
        self.save_record().await?;
        tokio::time::sleep(self.settle).await;
        if self.mine().await? {
            Ok(())
        } else {
            Err(WriteError::Taken)
        }
    }

    /// ロックがまだあり、記録が自分の印か
    async fn mine(&mut self) -> Result<bool, WriteError> {
        self.reload().await?;
        if !self.ids.contains_key(LOCK_TAB) {
            return Ok(false);
        }
        let raw = self.api.read(LOCK_TAB).await?;
        let rec: Option<LockRecord> = raw
            .first()
            .and_then(|r| r.first())
            .and_then(|v| serde_json::from_str(&text(v)).ok());
        Ok(rec.is_some_and(|r| r.boot == self.boot))
    }

    /// 自分の印でなければ手を引く
    async fn still_mine(&mut self) -> Result<(), WriteError> {
        if self.mine().await? {
            Ok(())
        } else {
            Err(WriteError::Taken)
        }
    }

    /// ロックを作る (記録を書いた状態で作るので、中身の無いロックは残らない)
    async fn acquire(&mut self) -> Result<(), WriteError> {
        self.lock_id = self.fresh_id();
        let body = serde_json::to_string(&self.record).expect("JSON");
        match self.api.batch(&lock_requests(self.lock_id, &body)).await {
            Ok(_) => Ok(()),
            Err(e) if uncertain(&e) => {
                // 入ったか分からない。タブの一覧を読み直して決める
                self.reload().await?;
                match self.ids.get(LOCK_TAB).map(|m| m.id) {
                    Some(id) if id == self.lock_id => Ok(()),
                    Some(_) => Err(WriteError::Stopped(
                        "ロックを作る間に、別の回がロックを作りました".into(),
                    )),
                    None => self
                        .api
                        .batch(&lock_requests(self.lock_id, &body))
                        .await
                        .map(|_| ()),
                }
            }
            Err(e) => Err(e),
        }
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
            self.idem(&[delete(old)]).await?;
        }
        let id = self.fresh_id();
        match self.api.batch(&[add(id, &title, rows, cols)]).await {
            Ok(_) => {}
            Err(e) if uncertain(&e) => {
                self.reload().await?;
                if self.ids.get(&title).map(|m| m.id) != Some(id) {
                    self.api.batch(&[add(id, &title, rows, cols)]).await?;
                }
            }
            Err(e) => return Err(e),
        }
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
            match self.api.put(&title, start + 1, &values[start..end]).await {
                Err(e) if uncertain(&e) => {
                    self.api.put(&title, start + 1, &values[start..end]).await?
                }
                r => r?,
            }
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

    /// `from` の値を `to` に行の束に分けて貼る (1 つずつ。どれも同じ結果になる更新)
    async fn paste_sliced(
        &mut self,
        to: &SheetMeta,
        from: i64,
        rows: usize,
        cols: usize,
        slice: usize,
        guard: bool,
    ) -> Result<(), WriteError> {
        let (r, c) = (rows.max(to.rows), cols.max(to.cols));
        // 戻すときは、束ごとに自分がまだ受け持っているかを確かめる (別の起動が控えを消したあとに貼らない)
        if guard {
            self.still_mine().await?;
        }
        // 消すのと 1 束目の貼り付けは 1 回の batchUpdate にする。写す元 (控え・段) が別の起動に消されていれば、
        // 消す方も入らない (確かめてから消すまでの間に割り込まれても、表を空にしない)
        let first = slice.max(1).min(rows);
        let mut reqs = vec![grid(to.id, r, c), clear(to.id, r, c)];
        if first > 0 {
            reqs.push(copy_rows(from, to.id, 0, first, cols));
        }
        self.idem(&reqs).await?;
        let mut start = first;
        while start < rows {
            let end = (start + slice.max(1)).min(rows);
            if guard {
                self.still_mine().await?;
            }
            self.idem(&[copy_rows(from, to.id, start, end, cols)])
                .await?;
            start = end;
        }
        self.idem(&[grid(to.id, rows, cols)]).await
    }

    /// 1 枚を入れ替える
    async fn swap(&mut self, p: &Planned, report: &mut Report) -> Result<(), WriteError> {
        // 書く値 (真偽の大文字・数の列) で照合する
        let values = cells(&p.table, &p.numeric);
        let want = digest(&to_table(&values).0);
        let chars: usize = values
            .iter()
            .flatten()
            .map(|v| text(v).chars().count())
            .sum();
        let target = self.ids.get(&p.name).cloned();
        // 前と新しい方の大きいほうで決める (戻すときは前の中身を貼る)。1 束の行数も、1 行の長いほうに合わせる
        let slice = (chars.max(p.prev_chars) > self.big_chars).then(|| {
            let prev_rows = target.as_ref().map_or(0, |t| t.rows).max(1);
            let avg = (chars as f64 / values.len().max(1) as f64)
                .max(p.prev_chars as f64 / prev_rows as f64);
            ((self.slice_chars / avg.max(1.0)).clamp(25.0, 5000.0) as usize).max(1)
        });
        let (stage, rows, cols) = self.stage(p, &values, &want).await?;
        drop(values);
        if let (true, Some(t)) = (p.name == super::state::STATE_TABLE, &target) {
            return self
                .swap_by_rename(p, t.clone(), stage, &want, report)
                .await;
        }
        let step = match &target {
            Some(t) => {
                let id = self.fresh_id();
                let dup = [
                    json!({"duplicateSheet": {"sourceSheetId": t.id, "newSheetId": id,
                        "newSheetName": format!("{BACKUP}{}", p.name), "insertSheetIndex": 0}}),
                    json!({"updateSheetProperties": {"properties": {"sheetId": id, "hidden": true},
                        "fields": "hidden"}}),
                ];
                match self.api.batch(&dup).await {
                    Ok(_) => {}
                    Err(e) if uncertain(&e) => {
                        self.reload().await?;
                        if self.by_id(id).is_none() {
                            self.api.batch(&dup).await?;
                        }
                    }
                    Err(e) => return Err(e),
                }
                Step {
                    name: p.name.clone(),
                    backup: Some(id),
                    renamed: false,
                    slice_rows: slice,
                }
            }
            None => Step {
                name: p.name.clone(),
                backup: None,
                renamed: false,
                slice_rows: slice,
            },
        };
        self.record.steps.push(step);
        self.save_record().await?;
        if let Some(n) = slice {
            // 大きい表は 1 回の写しを Google が断る (Python の記録)。行の束に分けて貼る
            let to = match &target {
                Some(t) => t.clone(),
                None => {
                    let id = self.fresh_id();
                    let req = json!({"addSheet": {"properties": {"sheetId": id, "title": p.name,
                        "gridProperties": {"rowCount": rows, "columnCount": cols}}}});
                    match self.api.batch(std::slice::from_ref(&req)).await {
                        Ok(_) => {}
                        Err(e) if uncertain(&e) => {
                            self.reload().await?;
                            if !self.ids.contains_key(&p.name) {
                                self.api.batch(&[req]).await?;
                            }
                        }
                        Err(e) => return Err(e),
                    }
                    self.reload().await?;
                    self.ids.get(&p.name).cloned().ok_or_else(|| {
                        WriteError::Stopped(format!("{}: 作った表が見つかりません", p.name))
                    })?
                }
            };
            self.paste_sliced(&to, stage, rows, cols, n, false).await?;
        } else {
            let requests = match &target {
                Some(t) => replace(t, stage, rows, cols),
                None => {
                    let id = self.fresh_id();
                    vec![
                        json!({"addSheet": {"properties": {"sheetId": id, "title": p.name,
                            "gridProperties": {"rowCount": rows, "columnCount": cols}}}}),
                        copy_rows(stage, id, 0, rows, cols),
                    ]
                }
            };
            match self.api.batch(&requests).await {
                Ok(_) => {}
                Err(e) if uncertain(&e) => {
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
        }
        self.reload().await?;
        if self.read_digest(&p.name).await? != want {
            return Err(WriteError::Stopped(format!(
                "{}: 入れ替えたあとに読み戻すと違いました",
                p.name
            )));
        }
        self.idem(&[delete(stage)]).await?;
        self.reload().await?;
        report.written.push((p.name.clone(), p.table.rows.len()));
        Ok(())
    }

    /// 名前の付け替えで入れ替える (`CS_日次状態`。複製は Google が毎回断った。写さないので大きさによらない)。
    /// 前の表は控えの名前にして隠し、段のタブを表の名前にする (1 回の batchUpdate)
    async fn swap_by_rename(
        &mut self,
        p: &Planned,
        old: SheetMeta,
        stage: i64,
        want: &str,
        report: &mut Report,
    ) -> Result<(), WriteError> {
        self.record.steps.push(Step {
            name: p.name.clone(),
            backup: Some(old.id),
            renamed: true,
            slice_rows: None,
        });
        self.save_record().await?;
        let reqs = [
            rename(old.id, &format!("{BACKUP}{}", p.name), true),
            rename(stage, &p.name, false),
        ];
        match self.api.batch(&reqs).await {
            Ok(_) => {}
            Err(e) if uncertain(&e) => {
                report.settled += 1;
                self.reload().await?;
                match self.ids.get(&p.name).map(|m| m.id) {
                    Some(id) if id == stage => {}
                    Some(id) if id == old.id => {
                        self.api.batch(&reqs).await?;
                    }
                    _ => {
                        return Err(WriteError::Stopped(format!(
                            "{}: 付け替えが途中かどうか分かりません",
                            p.name
                        )))
                    }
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
        report.written.push((p.name.clone(), p.table.rows.len()));
        Ok(())
    }

    /// 書いた表を控えから戻し、段・控え・ロックを消す
    async fn rollback(&mut self) -> Result<(), WriteError> {
        self.reload().await?;
        for step in self.record.steps.clone().iter().rev() {
            // 1 枚ごとに、まだ自分が受け持っているかを確かめ (ids も読み直す)、戻したら時刻を進める
            self.still_mine().await?;
            let target = self.ids.get(&step.name).cloned();
            let missing = |what: &str| {
                WriteError::RollbackFailed(format!("{} の{what}がありません", step.name))
            };
            match (step.backup, target) {
                (Some(b), t) if step.renamed => {
                    if t.as_ref().is_some_and(|t| t.id == b) {
                        // 付け替えの前に止まった
                        continue;
                    }
                    if self.by_id(b).is_none() {
                        return Err(missing("控えのタブ"));
                    }
                    let mut reqs: Vec<Value> = t.iter().map(|t| delete(t.id)).collect();
                    reqs.push(rename(b, &step.name, false));
                    match self.api.batch(&reqs).await {
                        Ok(_) => {}
                        Err(e) if uncertain(&e) => {
                            self.reload().await?;
                            if self.ids.get(&step.name).map(|m| m.id) != Some(b) {
                                return Err(WriteError::RollbackFailed(format!(
                                    "{}: 名前を戻せたか分かりません",
                                    step.name
                                )));
                            }
                        }
                        Err(e) => return Err(e),
                    }
                    self.reload().await?;
                }
                (Some(b), Some(t)) => {
                    let Some(bk) = self.by_id(b) else {
                        return Err(missing("控えのタブ"));
                    };
                    match step.slice_rows {
                        Some(n) => self.paste_sliced(&t, b, bk.rows, bk.cols, n, true).await?,
                        None => self.idem(&replace(&t, b, bk.rows, bk.cols)).await?,
                    }
                }
                (Some(_), None) => return Err(missing("表")),
                (None, Some(t)) => {
                    self.idem(&[delete(t.id)]).await?;
                    self.reload().await?;
                }
                (None, None) => {}
            }
            // 時刻を進める前にも確かめる (別の起動の印を自分の印で上書きしない)
            self.still_mine().await?;
            self.save_record().await?;
        }
        // 控えを消す前に、戻した中身が控えと同じかを確かめる (別の起動が途中で貼った・欠けた、を見逃さない)
        self.verify_restored().await?;
        self.still_mine().await?;
        self.cleanup().await
    }

    /// 戻した表が前の中身と同じかを確かめる。違えば控えとロックを残して止める (次の見直しでもう一度戻す)
    async fn verify_restored(&mut self) -> Result<(), WriteError> {
        self.reload().await?;
        for step in self.record.steps.clone() {
            let target = self.ids.get(&step.name).cloned();
            let ok = match (step.backup, target) {
                // 名前を付け替えた表: 控えのタブがその名前に戻っていること
                (Some(b), t) if step.renamed => t.is_some_and(|t| t.id == b),
                // 貼って戻した表: 控えと同じ中身
                (Some(b), Some(t)) => match self.by_id(b) {
                    Some(bk) => {
                        let back = self.read_digest(&bk.title).await?;
                        t.id != b && self.read_digest(&step.name).await? == back
                    }
                    None => false,
                },
                (Some(_), None) => false,
                // 新しく作った表: 消えていること
                (None, t) => t.is_none(),
            };
            if !ok {
                return Err(WriteError::RollbackFailed(format!(
                    "{}: 戻した中身が前の中身と違います。控えとロックを残しました (次の見直しでもう一度戻します)",
                    step.name
                )));
            }
        }
        Ok(())
    }

    /// 段・控え・ロックのタブを消す。応答が失われても、タブの一覧を読み直して決める (3 回まで)
    async fn cleanup(&mut self) -> Result<(), WriteError> {
        let mut last: Option<WriteError> = None;
        for i in 0..=CLEANUP_TRIES {
            if i > 0 {
                tokio::time::sleep(CLEANUP_WAIT * i).await;
            }
            if let Err(e) = self.reload().await {
                last = Some(e);
                continue;
            }
            let ids: Vec<Value> = self
                .ids
                .values()
                .filter(|m| {
                    m.title.starts_with(STAGE) || m.title.starts_with(BACKUP) || m.title == LOCK_TAB
                })
                .map(|m| delete(m.id))
                .collect();
            if ids.is_empty() {
                return Ok(());
            }
            if i == CLEANUP_TRIES {
                break;
            }
            if let Err(e) = self.api.batch(&ids).await {
                last = Some(e);
            }
        }
        Err(last.unwrap_or_else(|| {
            WriteError::Stopped("控え・ロックのタブが消えずに残っています".into())
        }))
    }
}

/// 起動のときなどに、途中で止まった回の残りを片付けた結果
#[derive(Debug, PartialEq)]
pub enum Recovery {
    /// ロックは無い
    NoLock,
    /// 書いた表を前の中身に戻した
    RolledBack,
    /// 書き終えていたので、控えとロックを消した
    Cleaned,
    /// 別の起動が書いている (最後の更新が新しい)。あとで見直す
    Busy,
    /// HR_HR の記録ではないロック (触らない)
    Foreign,
}

/// 残ったロックを見て、途中で止まった回なら戻す (時刻・曜日によらない)
pub async fn recover<A: SheetApi>(api: &A, now: DateTime<Utc>) -> Result<Recovery, WriteError> {
    recover_as(api, now, boot_id()).await
}

async fn recover_as<A: SheetApi>(
    api: &A,
    now: DateTime<Utc>,
    boot: &str,
) -> Result<Recovery, WriteError> {
    recover_with(api, now, boot, TAKEOVER_SETTLE).await
}

async fn recover_with<A: SheetApi>(
    api: &A,
    now: DateTime<Utc>,
    boot: &str,
    settle: Duration,
) -> Result<Recovery, WriteError> {
    let mut tx = Tx::new(api, now);
    tx.boot = boot.to_string();
    tx.settle = settle;
    tx.reload().await?;
    match tx.inspect(now).await? {
        Found::None => Ok(Recovery::NoLock),
        Found::Foreign => Ok(Recovery::Foreign),
        Found::Busy => Ok(Recovery::Busy),
        Found::Leftover(rec) => {
            let done = rec.done;
            let r = async {
                tx.take_over(rec).await?;
                if done {
                    tx.cleanup().await?;
                    Ok(Recovery::Cleaned)
                } else {
                    tx.rollback().await?;
                    Ok(Recovery::RolledBack)
                }
            }
            .await;
            match r {
                Err(WriteError::Taken) => Ok(Recovery::Busy),
                r => r,
            }
        }
    }
}

/// 書く。`plan` の順に入れ替える (`CS_日次状態` を最後に置く)。失敗したら書いた表を戻す。
/// `deadline` を過ぎたら次の表に進まず、書いた表を戻して止める (書く段の時間の上限)
pub async fn commit<A: SheetApi>(
    api: &A,
    plan: &[Planned],
    now: DateTime<Utc>,
    deadline: Option<std::time::Instant>,
) -> Result<Report, WriteError> {
    commit_with(api, plan, now, deadline, BIG_TAB_CHARS, SLICE_CHARS).await
}

async fn commit_with<A: SheetApi>(
    api: &A,
    plan: &[Planned],
    now: DateTime<Utc>,
    deadline: Option<std::time::Instant>,
    big_chars: usize,
    slice_chars: f64,
) -> Result<Report, WriteError> {
    for p in plan {
        if !p.name.starts_with("CS_") {
            return Err(WriteError::Stopped(format!(
                "CS_ で始まらない表は書きません: {}",
                p.name
            )));
        }
    }
    // CS_日次状態 (次の夜へ引き継ぐもの) は最後に書く。先に書くと、あとの表で止まって戻したときも、
    // 次の夜は書けなかった表の中身を読んだつもりで進む
    if let Some(i) = plan
        .iter()
        .position(|p| p.name == super::state::STATE_TABLE)
    {
        if i + 1 != plan.len() {
            return Err(WriteError::Stopped(format!(
                "{} は最後に書きます (書く順が違います)",
                super::state::STATE_TABLE
            )));
        }
    }
    let mut tx = Tx::new(api, now);
    tx.big_chars = big_chars;
    tx.slice_chars = slice_chars;
    tx.reload().await?;
    // 1. ロック
    match tx.inspect(now).await? {
        Found::None => {}
        // 記録が読めないロックは Python の夜の更新 (中身の無い隠しタブ。期限で消えない) などのもの。触らずに止める
        Found::Foreign => {
            return Err(WriteError::Stopped(
                "ロックのタブがあります (HR_HR の記録ではありません。Python の夜の更新が書いているか、途中で止まっています)".into(),
            ))
        }
        Found::Busy => {
            return Err(WriteError::Stopped(
                "別の回が書いています (ロックのタブがあります)".into(),
            ))
        }
        Found::Leftover(rec) => {
            let done = rec.done;
            if let Err(e) = tx.take_over(rec).await {
                return Err(match e {
                    WriteError::Taken => WriteError::Stopped(
                        "別の起動が、途中で止まった回の残りを片付けています".into(),
                    ),
                    e => e,
                });
            }
            if done {
                tx.cleanup().await?;
                return Err(WriteError::Stopped(
                    "前の回は書き終えていたので、残っていた控えとロックを消しました。今回は書いていません"
                        .into(),
                ));
            }
            tx.rollback().await?;
            return Err(WriteError::Stopped(
                "前の回が途中で止まっていたので、書いた表を前の中身に戻しました。今回は書いていません"
                    .into(),
            ));
        }
    }
    tx.acquire().await?;
    let result = run(&mut tx, plan, deadline).await;
    match result {
        Ok(r) => {
            // 書き終えた印を先に残す (片付けが途中で止まっても、次の回が戻さない)
            tx.record.done = true;
            if let Err(e) = tx.save_record().await {
                tracing::warn!(error = %e, "consulting sync: 書き終えた印を残せませんでした");
            }
            match tx.cleanup().await {
                Ok(()) => Ok(r),
                // 書き終えたあとの片付けだけが失敗。表は新しい中身。次の回・起動のときに片付ける
                Err(e) => Err(WriteError::RollbackFailed(format!(
                    "書き終えましたが、控え・ロックのタブを消せませんでした ({e})。次に見直すときに消します"
                ))),
            }
        }
        Err(e) => match tx.rollback().await {
            Ok(()) => Err(match e {
                WriteError::Stopped(m) => {
                    WriteError::Stopped(format!("{m} (書いた表は前の中身に戻しました)"))
                }
                other => WriteError::Stopped(format!("{other} (書いた表は前の中身に戻しました)")),
            }),
            Err(r) => Err(WriteError::RollbackFailed(format!("{e} のあと {r}"))),
        },
    }
}

async fn run<A: SheetApi>(
    tx: &mut Tx<'_, A>,
    plan: &[Planned],
    deadline: Option<std::time::Instant>,
) -> Result<Report, WriteError> {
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
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            return Err(WriteError::Stopped(format!(
                "書く段の時間の上限を過ぎたので {} から先は書きません",
                p.name
            )));
        }
        tx.swap(p, &mut report).await?;
        // 表ごとにロックの更新の時刻を進める (別の起動が「止まった回」と見なさないように)
        tx.save_record().await?;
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
    /// 中身の字数
    pub chars: usize,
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
        let chars = v.iter().flatten().map(|c| text(c).chars().count()).sum();
        let (table, numeric) = to_table(&v);
        drop(v);
        let digest = digest(&table);
        out.insert(
            m.title,
            Read {
                table,
                numeric,
                digest,
                chars,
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
        /// これより字の多いタブの複製を断る (Google の 500。入らない)
        pub refuse_dup_chars: RefCell<Option<usize>>,
        /// これより字の多い範囲の写しを断る (Google の 500。入らない)
        pub refuse_copy_chars: RefCell<Option<usize>>,
        /// この回数より後の batch・put は全部失敗する (書いている途中でアプリが落ちたことにする)
        pub dead_after: RefCell<Option<usize>>,
        /// `dead_after` の回数の batch のあとの put も失敗させる
        pub dead_puts: RefCell<bool>,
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

    fn chars(v: &[Vec<Value>]) -> usize {
        v.iter().flatten().map(|c| text(c).chars().count()).sum()
    }

    /// 断る大きさを超えるか (複製・写し)
    fn too_big(
        t: &BTreeMap<String, Tab>,
        req: &Value,
        dup: Option<usize>,
        copy: Option<usize>,
    ) -> bool {
        let tab = |id: i64| t.values().find(|x| x.id == id);
        if let (Some(d), Some(lim)) = (req.get("duplicateSheet"), dup) {
            return tab(d["sourceSheetId"].as_i64().unwrap())
                .is_some_and(|x| chars(&x.values) > lim);
        }
        if let (Some(c), Some(lim)) = (req.get("copyPaste"), copy) {
            let s = &c["source"];
            let start = s["startRowIndex"].as_u64().unwrap_or(0) as usize;
            let (id, end, _) = rect(s);
            return tab(id).is_some_and(|x| {
                chars(&x.values[start.min(x.values.len())..end.min(x.values.len())]) > lim
            });
        }
        false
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
            let id = p["sheetId"].as_i64().unwrap();
            if let Some(title) = p.get("title").and_then(Value::as_str) {
                let k = t
                    .iter()
                    .find(|(_, x)| x.id == id)
                    .map(|(k, _)| k.clone())
                    .ok_or("無いタブ")?;
                if k != title && t.contains_key(title) {
                    return Err("同じ名前".into());
                }
                let tab = t.remove(&k).unwrap();
                t.insert(title.to_string(), tab);
            }
            let tab = by_id(t, id).ok_or("無いタブ")?;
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
        } else if let Some(u) = req.get("updateCells") {
            let id = u["start"]["sheetId"].as_i64().unwrap();
            let tab = by_id(t, id).ok_or("無いタブ")?;
            let cell = u["rows"][0]["values"][0]["userEnteredValue"]["stringValue"].clone();
            tab.values = vec![vec![cell]];
        } else if let Some(c) = req.get("copyPaste") {
            let start = c["source"]["startRowIndex"].as_u64().unwrap_or(0) as usize;
            let (sid, rows, cols) = rect(&c["source"]);
            let (did, drows, dcols) = rect(&c["destination"]);
            let src = by_id(t, sid).ok_or("無いタブ")?.values.clone();
            let dst = by_id(t, did).ok_or("無いタブ")?;
            if drows > dst.rows || dcols > dst.cols {
                return Err("枠の外".into());
            }
            let mut v = dst.values.clone();
            v.resize(rows.max(v.len()), Vec::new());
            for (i, row) in v.iter_mut().enumerate().take(rows).skip(start) {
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
            if self.dead_after.borrow().is_some_and(|n| {
                let b = *self.batches.borrow();
                b > n || (*self.dead_puts.borrow() && b >= n)
            }) {
                return Err(WriteError::Stopped("落ちた".into()));
            }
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
            if self.dead_after.borrow().is_some_and(|d| n > d) {
                return Err(WriteError::Stopped("落ちた".into()));
            }
            let fail = *self.fail_batch.borrow();
            let mut copy = self.tabs.borrow().clone();
            let (dup, cp) = (
                *self.refuse_dup_chars.borrow(),
                *self.refuse_copy_chars.borrow(),
            );
            for r in requests {
                if too_big(&copy, r, dup, cp) {
                    return Err(WriteError::Google {
                        label: "偽の 500".into(),
                        kind: "http_500".into(),
                        uncertain: true,
                    });
                }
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
        let prev_chars = f.tabs.borrow().get(name).map_or(0, |t| {
            t.values
                .iter()
                .flatten()
                .map(|c| text(c).chars().count())
                .sum()
        });
        let (new, _) = to_table(&v(rows));
        Planned {
            name: name.into(),
            table: new,
            numeric,
            baseline,
            prev_chars,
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
        let r = block(commit(&f, &plan, now(), None)).unwrap();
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
        // 2 枚目の付け替え (lock・add・duplicate・replace・delete・add のあと) で入らずに失敗させる
        *f.fail_batch.borrow_mut() = Some((7, false, false));
        let e = block(commit(&f, &plan, now(), None)).unwrap_err();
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
        // lock=1, add(stage)=2, 付け替え=3 を入れたうえで失敗にする
        *f.fail_batch.borrow_mut() = Some((3, true, true));
        let r = block(commit(&f, &plan, now(), None)).unwrap();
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
        let e = block(commit(&f, &plan, now(), None)).unwrap_err();
        assert!(e.to_string().contains("変わっています"), "{e}");
        *f.on_read.borrow_mut() = None;
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["other"]]));
        assert!(!f.tabs.borrow().contains_key(LOCK_TAB));
    }

    #[test]
    fn 新しいロックがあれば止め古いロックは戻してから止める() {
        let f = base();
        // 途中で止まった回 (別の起動): CS_日次状態 を書き替えたが、控えとロックが残っている
        let started = now() - chrono::Duration::minutes(10);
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
        // 30 分以内に更新があれば別の起動が書いているとみなして触らない
        let e = block(commit(&f, &plan, now(), None)).unwrap_err();
        assert!(e.to_string().contains("別の回"), "{e}");
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["half"]]));
        // 長く更新が無ければ控えから戻して止める (今回は書かない)
        let e = block(commit(&f, &plan, now() + chrono::Duration::hours(2), None)).unwrap_err();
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
        let e = block(commit(&f, &plan, now() + chrono::Duration::days(3), None)).unwrap_err();
        assert!(e.to_string().contains("HR_HR の記録ではありません"), "{e}");
        assert!(f.tabs.borrow().contains_key(LOCK_TAB));
        assert!(f.tabs.borrow().contains_key(&format!("{BACKUP}CS_取引")));
        assert_eq!(*f.batches.borrow(), 0);
    }

    /// 大きい表 (`CS_取引` は 1 行が長く、`CS_日次状態` はさらに大きい) を持つシート
    fn big() -> Fake {
        let long = "x".repeat(200);
        let rows = |n: usize, tag: &str| -> Vec<Vec<Value>> {
            let mut v = vec![vec![json!("deal_id"), json!("memo")]];
            v.extend((0..n).map(|i| vec![json!(format!("{tag}{i}")), json!(long.clone())]));
            v
        };
        let mut state = v(&[&["part"], &["old"]]);
        state.extend((0..100).map(|_| vec![json!("y".repeat(300))]));
        Fake::with(&[
            ("CS_取引", rows(60, "old")),
            ("CS_日次状態", state),
            ("他のタブ", v(&[&["x"]])),
        ])
    }

    fn state_old() -> Vec<Vec<Value>> {
        let mut state = v(&[&["part"], &["old"]]);
        state.extend((0..100).map(|_| vec![json!("y".repeat(300))]));
        state
    }

    fn big_plan(f: &Fake, tag: &str) -> Vec<Planned> {
        let long = "x".repeat(200);
        let mut rows: Vec<Vec<String>> = vec![vec!["deal_id".into(), "memo".into()]];
        rows.extend((0..60).map(|i| vec![format!("{tag}{i}"), long.clone()]));
        let refs: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(String::as_str).collect())
            .collect();
        let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
        vec![
            plan_for(f, "CS_取引", &slices),
            plan_for(f, "CS_日次状態", &[&["part"], &["new"]]),
        ]
    }

    #[test]
    fn 大きい表は分けて貼り日次状態は名前の付け替えで入れ替える() {
        let f = big();
        // 1 回の写しは 6,000 字まで、複製は 20,000 字まで (Google が断る大きさの代わり)。
        // CS_取引 (約 12,000 字) は一括では写せず、CS_日次状態 (約 30,000 字) は複製できない
        *f.refuse_copy_chars.borrow_mut() = Some(6_000);
        *f.refuse_dup_chars.borrow_mut() = Some(20_000);
        let plan = big_plan(&f, "new");
        // 線を小さくして試す: 3,000 字を超えるので分けて貼る
        let r = block(commit_with(&f, &plan, now(), None, 3_000, 2_000.0)).unwrap();
        assert_eq!(r.written.len(), 2);
        assert_eq!(f.values("CS_取引")[60][0], json!("new59"));
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["new"]]));
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    #[test]
    fn 分けて貼る途中で失敗しても控えから分けて戻す() {
        let f = big();
        *f.refuse_copy_chars.borrow_mut() = Some(6_000);
        *f.refuse_dup_chars.borrow_mut() = Some(20_000);
        let before = f.values("CS_取引");
        let plan = big_plan(&f, "new");
        // lock=1, add=2, 複製=3, 大きさと消す=4, 1 束目=5, 2 束目=6 で失敗
        *f.fail_batch.borrow_mut() = Some((6, false, false));
        let e = block(commit_with(&f, &plan, now(), None, 3_000, 2_000.0)).unwrap_err();
        assert!(e.to_string().contains("戻しました"), "{e}");
        assert_eq!(f.values("CS_取引"), before);
        assert_eq!(f.values("CS_日次状態"), state_old());
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    #[test]
    fn 書いている途中で落ちても次に見直したときに戻す() {
        let f = big();
        *f.refuse_copy_chars.borrow_mut() = Some(6_000);
        let before = f.values("CS_取引");
        let plan = big_plan(&f, "new");
        // 2 束目を貼ったところで落ちる (以後の呼び出しは全部失敗。戻せない)
        *f.dead_after.borrow_mut() = Some(6);
        let e = block(commit_with(&f, &plan, now(), None, 3_000, 2_000.0)).unwrap_err();
        assert!(matches!(e, WriteError::RollbackFailed(_)), "{e}");
        assert_ne!(f.values("CS_取引"), before);
        // 起動し直した (落ちた回とは別の起動) ことにして、30 分以上たってから見直す
        *f.dead_after.borrow_mut() = None;
        set_lock_boot(&f, "前の起動");
        let r = block(recover(&f, now() + chrono::Duration::minutes(31))).unwrap();
        assert_eq!(r, Recovery::RolledBack);
        assert_eq!(f.values("CS_取引"), before);
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    #[test]
    fn 機械ごと止まった回は次に起きた回が始める前に戻し夜の記録も書き直す() {
        use crate::consulting_sync::night_log;
        use crate::consulting_sync::nightly::{recover_at, LockState};
        let f = big();
        *f.refuse_copy_chars.borrow_mut() = Some(6_000);
        let before = f.values("CS_取引");
        // 前の夜は「動いている」と書いたあと、書く途中で機械ごと止まった (終わりの記録を書けていない)
        let jst = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
        let night = now().with_timezone(&jst);
        block(night_log::append(
            &f,
            &night_log::Entry {
                night: night.date_naive(),
                result: night_log::RUNNING,
                reason: String::new(),
                attempts: 1,
                woke: night,
                ended: night,
                machine: "cron",
            },
        ))
        .unwrap();
        let plan = big_plan(&f, "new");
        *f.dead_after.borrow_mut() = Some(7);
        let e = block(commit_with(&f, &plan, now(), None, 3_000, 2_000.0)).unwrap_err();
        assert!(matches!(e, WriteError::RollbackFailed(_)), "{e}");
        assert_ne!(f.values("CS_取引"), before, "半端な表が残っている");
        // 昼に Trigger Run で起きた (別の起動、31 分以上あと)
        *f.dead_after.borrow_mut() = None;
        set_lock_boot(&f, "前の夜の機械");
        let later = now() + chrono::Duration::hours(10);
        let r = block(recover_at(&f, later));
        assert_eq!(r, LockState::Recovered(Recovery::RolledBack));
        assert_eq!(f.values("CS_取引"), before);
        assert!(!f
            .tabs
            .borrow()
            .keys()
            .any(|k| k.starts_with("_consulting_")));
        let log = f.values(night_log::TAB);
        assert_eq!(text(&log[1][1]), night_log::STOPPED);
        assert!(text(&log[1][2]).contains("戻した"));
        // もう残っていなければ何もしない
        assert_eq!(block(recover_at(&f, later)), LockState::Clear);
    }

    #[test]
    fn 前が大きく新しい方が小さい表も分けて戻す() {
        let f = big();
        *f.refuse_copy_chars.borrow_mut() = Some(6_000);
        let before = f.values("CS_取引");
        // CS_取引 を小さくする (前は約 12,000 字、新しい方は数十字)
        let plan = vec![
            plan_for(&f, "CS_取引", &[&["deal_id", "memo"], &["1", "a"]]),
            plan_for(&f, "CS_日次状態", &[&["part"], &["new"]]),
        ];
        // CS_日次状態 の付け替え (最後の batch) で入らずに失敗させ、CS_取引 を控えから戻させる
        let probe = copy_of(&f);
        block(commit_with(&probe, &plan, now(), None, 3_000, 2_000.0)).unwrap();
        let last = *probe.batches.borrow() - 1;
        *f.fail_batch.borrow_mut() = Some((last, false, false));
        let e = block(commit_with(&f, &plan, now(), None, 3_000, 2_000.0)).unwrap_err();
        assert!(e.to_string().contains("戻しました"), "{e}");
        assert_eq!(f.values("CS_取引"), before);
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    /// 同じ中身・同じ設定の偽のシートを作る
    fn copy_of(f: &Fake) -> Fake {
        let g = Fake::default();
        *g.tabs.borrow_mut() = f.tabs.borrow().clone();
        *g.refuse_copy_chars.borrow_mut() = *f.refuse_copy_chars.borrow();
        *g.refuse_dup_chars.borrow_mut() = *f.refuse_dup_chars.borrow();
        g
    }

    /// A の `at` 回目の呼び出しの前 (`after` なら後) に、別の起動 B が残りの片付けを最後まで行う
    struct Gate<'a> {
        inner: &'a Fake,
        at: usize,
        after: bool,
        calls: std::cell::Cell<usize>,
        other: RefCell<Option<Result<Recovery, String>>>,
    }

    use std::cell::RefCell;

    impl Gate<'_> {
        async fn tick(&self, phase_after: bool) {
            if phase_after != self.after {
                return;
            }
            if !phase_after {
                self.calls.set(self.calls.get() + 1);
            }
            if self.calls.get() == self.at && self.other.borrow().is_none() {
                let later = now() + chrono::Duration::minutes(31);
                let r = Box::pin(recover_as(self.inner, later, "B")).await;
                *self.other.borrow_mut() = Some(r.map_err(|e| e.to_string()));
            }
        }
    }

    impl SheetApi for Gate<'_> {
        async fn sheets(&self) -> Result<Vec<SheetMeta>, WriteError> {
            self.tick(false).await;
            let r = self.inner.sheets().await;
            self.tick(true).await;
            r
        }
        async fn read(&self, title: &str) -> Result<Vec<Vec<Value>>, WriteError> {
            self.tick(false).await;
            let r = self.inner.read(title).await;
            self.tick(true).await;
            r
        }
        async fn put(
            &self,
            title: &str,
            first_row: usize,
            rows: &[Vec<Value>],
        ) -> Result<(), WriteError> {
            self.tick(false).await;
            let r = self.inner.put(title, first_row, rows).await;
            self.tick(true).await;
            r
        }
        async fn batch(&self, requests: &[Value]) -> Result<Value, WriteError> {
            self.tick(false).await;
            let r = self.inner.batch(requests).await;
            self.tick(true).await;
            r
        }
    }

    #[test]
    fn 二つの起動が同時に残りを片付けても元に戻らないものは無い() {
        // 落ちる場所 (書いている途中の batch の回数 × 落ちたあとの put) で残りを作り、
        // A が片付ける途中のどこか (呼び出しの前・後) に、別の起動 B が割り込んで最後まで片付ける
        let mut cases = 0;
        let mut bad: Vec<String> = Vec::new();
        for crash in 1..=14 {
            for dead_puts in [false, true] {
                let seed = big();
                *seed.refuse_copy_chars.borrow_mut() = Some(6_000);
                *seed.refuse_dup_chars.borrow_mut() = Some(20_000);
                let old = (seed.values("CS_取引"), seed.values("CS_日次状態"));
                let plan = big_plan(&seed, "new");
                *seed.dead_after.borrow_mut() = Some(crash);
                *seed.dead_puts.borrow_mut() = dead_puts;
                if block(commit_with(&seed, &plan, now(), None, 3_000, 2_000.0)).is_ok() {
                    continue;
                }
                *seed.dead_after.borrow_mut() = None;
                *seed.dead_puts.borrow_mut() = false;
                if !seed.tabs.borrow().contains_key(LOCK_TAB) {
                    continue;
                }
                set_lock_boot(&seed, "前の起動");
                let done = {
                    let t = seed.tabs.borrow();
                    let rec: Value =
                        serde_json::from_str(t[LOCK_TAB].values[0][0].as_str().unwrap()).unwrap();
                    rec["done"].as_bool().unwrap_or(false)
                };
                // A だけで片付けたときの呼び出しの数
                let alone = copy_of(&seed);
                let probe = Gate {
                    inner: &alone,
                    at: 0,
                    after: false,
                    calls: Default::default(),
                    other: RefCell::new(None),
                };
                let later = now() + chrono::Duration::minutes(31);
                block(recover_as(&probe, later, "A")).unwrap();
                let n = probe.calls.get();
                for at in 1..=n {
                    for after in [false, true] {
                        cases += 1;
                        let f = copy_of(&seed);
                        let g = Gate {
                            inner: &f,
                            at,
                            after,
                            calls: Default::default(),
                            other: RefCell::new(None),
                        };
                        let a = block(recover_as(&g, later, "A"));
                        // 両方が手を引いてロックが残ったら、次の見直し (別の起動 C) が片付ける
                        if f.tabs.borrow().contains_key(LOCK_TAB) {
                            let _ = block(recover_as(&f, now() + chrono::Duration::hours(3), "C"));
                        }
                        let want = if done {
                            (
                                plan_values(&plan, "CS_取引"),
                                plan_values(&plan, "CS_日次状態"),
                            )
                        } else {
                            old.clone()
                        };
                        let got = (f.values("CS_取引"), f.values("CS_日次状態"));
                        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
                        if got != want || names != ["CS_取引", "CS_日次状態", "他のタブ"]
                        {
                            bad.push(format!(
                                "crash={crash} dead_puts={dead_puts} at={at} after={after} a={a:?} b={:?} tabs={names:?}",
                                g.other.borrow()
                            ));
                        }
                    }
                }
            }
        }
        assert!(cases > 100, "試した組み合わせが少ない: {cases}");
        assert!(
            bad.is_empty(),
            "{} / {cases} 通りで元に戻らない: {:#?}",
            bad.len(),
            &bad[..bad.len().min(5)]
        );
    }

    /// 時間のかかる偽のシート (1 つの起動から見た呼び出し)。読み書きに 0.1 秒、写しを含む batch の返事に `paste`、
    /// `slow_put` 回目の印の書き込みだけ `put_delay` 遅れて入る (Google に 429 で待たされたことにする)
    struct Slow<'a> {
        inner: &'a Fake,
        paste: Duration,
        slow_put: usize,
        put_delay: Duration,
        puts: std::cell::Cell<usize>,
    }

    impl SheetApi for Slow<'_> {
        async fn sheets(&self) -> Result<Vec<SheetMeta>, WriteError> {
            tokio::time::sleep(Duration::from_millis(100)).await;
            self.inner.sheets().await
        }
        async fn read(&self, title: &str) -> Result<Vec<Vec<Value>>, WriteError> {
            tokio::time::sleep(Duration::from_millis(100)).await;
            self.inner.read(title).await
        }
        async fn put(
            &self,
            title: &str,
            first_row: usize,
            rows: &[Vec<Value>],
        ) -> Result<(), WriteError> {
            self.puts.set(self.puts.get() + 1);
            let wait = if self.puts.get() == self.slow_put {
                self.put_delay
            } else {
                Duration::from_millis(100)
            };
            tokio::time::sleep(wait).await;
            self.inner.put(title, first_row, rows).await
        }
        async fn batch(&self, requests: &[Value]) -> Result<Value, WriteError> {
            let copies = requests.iter().any(|r| r.get("copyPaste").is_some());
            let wait = if copies {
                self.paste
            } else {
                Duration::from_millis(100)
            };
            // 写しは頼んだ直後に入り、返事が遅れて届く (返事を待つ間に、相手の起動が次の手を進める)
            let r = self.inner.batch(requests).await;
            tokio::time::sleep(wait).await;
            r
        }
    }

    #[test]
    fn 貼り付けが遅く印の書き込みが遅れても欠けたまま戻したとは言わない() {
        // レビューで見つかった条件: 2 つの起動が数秒の差で同じ残りを見つけ、片方の印の書き込みが 65 秒遅れ、
        // 貼り付け 1 回が 5 秒の待ちより長い。待ちは本番と同じ 5 秒。時刻は止めた時計で進める
        let mut cases = 0;
        let mut bad: Vec<String> = Vec::new();
        for crash in 1..=14 {
            let seed = big();
            *seed.refuse_copy_chars.borrow_mut() = Some(6_000);
            *seed.refuse_dup_chars.borrow_mut() = Some(20_000);
            let old = (seed.values("CS_取引"), seed.values("CS_日次状態"));
            let plan = big_plan(&seed, "new");
            *seed.dead_after.borrow_mut() = Some(crash);
            if block(commit_with(&seed, &plan, now(), None, 3_000, 2_000.0)).is_ok() {
                continue;
            }
            *seed.dead_after.borrow_mut() = None;
            if !seed.tabs.borrow().contains_key(LOCK_TAB) {
                continue;
            }
            set_lock_boot(&seed, "前の起動");
            let done = {
                let t = seed.tabs.borrow();
                let rec: Value =
                    serde_json::from_str(t[LOCK_TAB].values[0][0].as_str().unwrap()).unwrap();
                rec["done"].as_bool().unwrap_or(false)
            };
            let want = if done {
                (
                    plan_values(&plan, "CS_取引"),
                    plan_values(&plan, "CS_日次状態"),
                )
            } else {
                old.clone()
            };
            for gap in [0u64, 1, 3, 6] {
                for paste in [0u64, 4, 8, 12, 16, 20] {
                    for slow_side in ["A", "B"] {
                        for slow_put in 1..=4 {
                            cases += 1;
                            let f = copy_of(&seed);
                            let side = |me: &str| Slow {
                                inner: &f,
                                paste: Duration::from_secs(paste),
                                slow_put: if me == slow_side { slow_put } else { 0 },
                                put_delay: Duration::from_secs(65),
                                puts: Default::default(),
                            };
                            let (sa, sb) = (side("A"), side("B"));
                            let later = now() + chrono::Duration::minutes(31);
                            let settle = Duration::from_secs(5);
                            let (a, b) = tokio::runtime::Builder::new_current_thread()
                                .enable_all()
                                .start_paused(true)
                                .build()
                                .unwrap()
                                .block_on(async {
                                    tokio::join!(recover_with(&sa, later, "A", settle), async {
                                        tokio::time::sleep(Duration::from_secs(gap)).await;
                                        recover_with(&sb, later, "B", settle).await
                                    })
                                });
                            let got = (f.values("CS_取引"), f.values("CS_日次状態"));
                            let said_restored =
                                matches!(a, Ok(Recovery::RolledBack | Recovery::Cleaned))
                                    || matches!(b, Ok(Recovery::RolledBack | Recovery::Cleaned));
                            let lock_left = f.tabs.borrow().contains_key(LOCK_TAB);
                            // 「戻した」と言ったのに欠けている、または控えとロックを消したのに欠けている
                            if got != want && (said_restored || !lock_left) {
                                bad.push(format!(
                                    "crash={crash} gap={gap} paste={paste} slow={slow_side}{slow_put} a={a:?} b={b:?} lock={lock_left}"
                                ));
                                continue;
                            }
                            // 残ったら、次の見直し (別の起動 C) が片付けて元に戻る
                            if lock_left {
                                let _ =
                                    block(recover_as(&f, now() + chrono::Duration::hours(3), "C"));
                            }
                            let got = (f.values("CS_取引"), f.values("CS_日次状態"));
                            let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
                            if got != want || names != ["CS_取引", "CS_日次状態", "他のタブ"]
                            {
                                bad.push(format!(
                                    "あとで戻らない crash={crash} gap={gap} paste={paste} slow={slow_side}{slow_put} a={a:?} b={b:?} tabs={names:?}"
                                ));
                            }
                        }
                    }
                }
            }
        }
        assert!(cases > 500, "試した組み合わせが少ない: {cases}");
        assert!(
            bad.is_empty(),
            "{} / {cases} 通りで欠けたまま: {:#?}",
            bad.len(),
            &bad[..bad.len().min(5)]
        );
    }

    fn plan_values(plan: &[Planned], name: &str) -> Vec<Vec<Value>> {
        let p = plan.iter().find(|p| p.name == name).unwrap();
        trimmed_for_test(&cells(&p.table, &p.numeric))
    }

    fn trimmed_for_test(v: &[Vec<Value>]) -> Vec<Vec<Value>> {
        let f = Fake::with(&[("t", v.to_vec())]);
        f.values("t")
    }

    /// ロックの記録の起動の印を書き替える (別の起動が残したことにする)
    fn set_lock_boot(f: &Fake, boot: &str) {
        let mut t = f.tabs.borrow_mut();
        let lock = t.get_mut(LOCK_TAB).unwrap();
        let mut rec: Value = serde_json::from_str(lock.values[0][0].as_str().unwrap()).unwrap();
        rec["boot"] = json!(boot);
        rec["updated_at"] = json!(now().to_rfc3339());
        lock.values = vec![vec![json!(rec.to_string())]];
    }

    #[test]
    fn 別の起動のロックは更新が新しければ待ち古ければ戻す() {
        let f = base();
        let plan = vec![plan_for(&f, "CS_日次状態", &[&["part"], &["new"]])];
        // 付け替えの直後に落ちる (以後の put・batch は全部失敗)
        *f.dead_after.borrow_mut() = Some(3);
        *f.dead_puts.borrow_mut() = true;
        assert!(block(commit(&f, &plan, now(), None)).is_err());
        *f.dead_puts.borrow_mut() = false;
        *f.dead_after.borrow_mut() = None;
        set_lock_boot(&f, "新しい起動");
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["new"]]));
        // 新旧の起動が重なる間 (更新から 5 分): 書いている途中かもしれないので触らない
        let r = block(recover(&f, now() + chrono::Duration::minutes(5))).unwrap();
        assert_eq!(r, Recovery::Busy);
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["new"]]));
        // 30 分以上更新が無い: 名前を戻して前の中身にする
        let r = block(recover(&f, now() + chrono::Duration::minutes(40))).unwrap();
        assert_eq!(r, Recovery::RolledBack);
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["old"]]));
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    #[test]
    fn ロックを作った応答や片付けの応答が失われても読み直して続ける() {
        // ロックを作った応答が失われる (入っている)
        let f = base();
        let plan = vec![plan_for(&f, "CS_日次状態", &[&["part"], &["new"]])];
        *f.fail_batch.borrow_mut() = Some((1, true, true));
        block(commit(&f, &plan, now(), None)).unwrap();
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["new"]]));
        assert!(!f.tabs.borrow().contains_key(LOCK_TAB));
        // 片付け (lock=1, add=2, 付け替え=3, 片付け=4) の応答が失われる (入っている)
        let f = base();
        let plan = vec![plan_for(&f, "CS_日次状態", &[&["part"], &["new"]])];
        *f.fail_batch.borrow_mut() = Some((4, true, true));
        block(commit(&f, &plan, now(), None)).unwrap();
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    #[test]
    fn 書き終えた印のある残りは戻さず片付けるだけ() {
        let f = base();
        let plan = vec![plan_for(&f, "CS_日次状態", &[&["part"], &["new"]])];
        // lock=1, add=2, 付け替え=3。片付け (batch の 4 回目) から先が全部失敗する (書き終えた印の put は入る)
        *f.dead_after.borrow_mut() = Some(3);
        let e = block(commit(&f, &plan, now(), None)).unwrap_err();
        assert!(matches!(e, WriteError::RollbackFailed(_)), "{e}");
        *f.dead_after.borrow_mut() = None;
        let lock = f.tabs.borrow()[LOCK_TAB].values[0][0].clone();
        let rec: Value = serde_json::from_str(lock.as_str().unwrap()).unwrap();
        assert_eq!(rec["done"], json!(true));
        let r = block(recover(&f, now())).unwrap();
        assert_eq!(r, Recovery::Cleaned);
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["new"]]));
        let names: Vec<String> = f.tabs.borrow().keys().cloned().collect();
        assert_eq!(names, ["CS_取引", "CS_日次状態", "他のタブ"]);
    }

    #[test]
    fn 書く段の時間の上限を過ぎたら次の表に進まず戻す() {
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
        let past = std::time::Instant::now() - Duration::from_secs(1);
        let e = block(commit(&f, &plan, now(), Some(past))).unwrap_err();
        assert!(e.to_string().contains("時間の上限"), "{e}");
        assert_eq!(f.values("CS_取引"), before);
        assert!(!f.tabs.borrow().contains_key(LOCK_TAB));
    }

    #[test]
    fn cs_以外の表と日次状態が最後でない順は書かない() {
        let f = base();
        let plan = vec![plan_for(&f, "他のタブ", &[&["a"], &["b"]])];
        assert!(block(commit(&f, &plan, now(), None)).is_err());
        let plan = vec![
            plan_for(&f, "CS_日次状態", &[&["part"], &["new"]]),
            plan_for(
                &f,
                "CS_取引",
                &[&["deal_id", "amount", "is_active"], &["9", "1", "TRUE"]],
            ),
        ];
        let e = block(commit(&f, &plan, now(), None)).unwrap_err();
        assert!(e.to_string().contains("最後に書きます"), "{e}");
        assert_eq!(f.values("CS_日次状態"), v(&[&["part"], &["old"]]));
        assert!(!f.tabs.borrow().contains_key(LOCK_TAB));
    }

    /// AI の夜の 3 枚 (`AI_NIGHT_TABLES`) を、ほかの表と同じく書く
    fn ai_night() -> Fake {
        Fake::with(&[
            ("CS_取引", v(&[&["deal_id"], &["1"], &["2"]])),
            (
                "CS_メール履歴",
                v(&[&["mail_id", "種類"], &["m1", "日程"], &["m2", "種類なし"]]),
            ),
            (
                "CS_MTG実施日_メール由来",
                v(&[&["deal_id", "日付"], &["1", "2026-12-01"]]),
            ),
            (
                "CS_通話要約",
                v(&[&["call_id", "deal_id", "status"], &["c1", "1", "ok"]]),
            ),
            ("CS_日次状態", v(&[&["part"], &["old"]])),
        ])
    }

    fn ai_plan(f: &Fake) -> Vec<Planned> {
        vec![
            plan_for(f, "CS_取引", &[&["deal_id"], &["1"], &["2"], &["3"]]),
            plan_for(
                f,
                AI_NIGHT_TABLES[0],
                &[
                    &["mail_id", "種類"],
                    &["m1", "日程"],
                    &["m2", "日程"],
                    &["m3", "種類なし"],
                ],
            ),
            plan_for(
                f,
                AI_NIGHT_TABLES[1],
                &[
                    &["deal_id", "日付"],
                    &["1", "2026-12-01"],
                    &["2", "2026-12-20"],
                ],
            ),
            plan_for(
                f,
                AI_NIGHT_TABLES[2],
                &[
                    &["call_id", "deal_id", "status"],
                    &["c1", "1", "ok"],
                    &["c2", "2", "ok"],
                ],
            ),
            plan_for(f, "CS_日次状態", &[&["part"], &["new"]]),
        ]
    }

    #[test]
    fn ai_の夜の3枚も書きどこで失敗しても前の中身に戻す() {
        let f = ai_night();
        let plan = ai_plan(&f);
        let r = block(commit(&f, &plan, now(), None)).unwrap();
        assert_eq!(r.written.len(), plan.len());
        for p in &plan {
            assert_eq!(
                trimmed_for_test(&f.values(&p.name)),
                plan_values(&plan, &p.name),
                "{}",
                p.name
            );
        }
        assert!(f.tabs.borrow().keys().all(|k| k.starts_with("CS_")));

        // 書く途中の呼び出しのどこで失敗しても、5 枚とも前の中身に戻り、隠しタブが残らない
        let mut failed = 0;
        for k in 1..200 {
            let f = ai_night();
            let before: Vec<_> = plan.iter().map(|p| f.values(&p.name)).collect();
            let plan = ai_plan(&f);
            *f.fail_batch.borrow_mut() = Some((k, false, false));
            match block(commit(&f, &plan, now(), None)) {
                Ok(_) => break,
                Err(_) => {
                    for (p, b) in plan.iter().zip(&before) {
                        assert_eq!(&f.values(&p.name), b, "{k}: {}", p.name);
                    }
                    assert!(
                        f.tabs.borrow().keys().all(|t| t.starts_with("CS_")),
                        "{k}: 隠しタブが残った"
                    );
                    failed += 1;
                }
            }
        }
        // 5 枚を書く batch のどれでも失敗させた (表 1 枚につき 1 回以上)
        assert!(failed >= plan.len(), "{failed}");
    }
}
