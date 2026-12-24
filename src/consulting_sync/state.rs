//! `CS_日次状態` (次の夜へ渡すファイルをまとめた表) の読み書き。
//!
//! Python の `nightly.decode_state` / `encode_state` と同じ形・同じ確かめ:
//! - 行は `part` (0 から欠けずに並ぶ番号)・`sha256`・`data` (base64 を 40,000 文字ずつ分けたもの)
//! - 中身は `{"version": 1, "through": 時刻, "artifacts": {パス: 中身の文字}, ...}` を gzip にしたもの
//! - 照合の値 (中身の SHA-256) が全部の行で合うこと、版が 1、時刻に時差があること、
//!   ファイルが決まった一覧の中だけで、必ず要る 4 つがそろっていること

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};

use base64::Engine as _;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::Table;

pub const STATE_TABLE: &str = "CS_日次状態";

/// 状態に入れてよいファイル (Python の `nightly.ARTIFACTS` と同じ順)
pub const ARTIFACTS: [&str; 30] = [
    "consulting_owner/owner_history.json",
    "consulting_ml/histories.json",
    "consulting_mtg/search_cache.json",
    "consulting_mtg/verify_sample/contract_props.json",
    "consulting_mtg/consulting_extracted_main.jsonl",
    "consulting_call/call_summaries.jsonl",
    "consulting_mtg_mail/mail_hits.jsonl",
    "consulting_mtg_mail/deal_email_map.json",
    "meeting_digest/meetings.jsonl",
    "consulting_mtg/nightly_attempts.json",
    "consulting_mtg_mail/zoom_evidence.jsonl",
    "consulting_mtg/link_zero/reviews.json",
    "consulting_mtg_mail/nightly_body_backlog.json",
    "consulting_mtg_mail/zoom_evidence_version.json",
    "consulting_mtg/link_zero/classify_progress.json",
    "consulting_mtg/link_zero/nightly_scope.json",
    "consulting_mtg/link_zero/ai_reviews.json",
    "consulting_mtg/link_zero/link_signals.json",
    "consulting_mtg/link_zero/deal_choices.json",
    "consulting_mtg_mail/mail_history_signals.jsonl",
    "consulting_mtg_mail/zoom_cache.json",
    "consulting_mtg_mail/zoom_cache_date.json",
    "consulting_mtg_mail/mail_history.jsonl",
    "consulting_mtg_mail/zoom_held_dates.json",
    "consulting_mtg_mail/recording_id_links.jsonl",
    "consulting_mtg_mail/repoint_mails.jsonl",
    "consulting_mtg_mail/id_topic_conflicts.jsonl",
    "consulting_dashboard/read_retry.json",
    "consulting_dashboard/failures.json",
    "consulting_mtg/extract_failures.json",
];

/// 必ず要るファイル (Python の `REQUIRED = ARTIFACTS[:2] + ARTIFACTS[6:8]`)
pub const REQUIRED: [&str; 4] = [ARTIFACTS[0], ARTIFACTS[1], ARTIFACTS[6], ARTIFACTS[7]];

/// 1 行に入れる base64 の文字数 (Python と同じ)
const PART_CHARS: usize = 40_000;

/// 読んだ状態
#[derive(Debug, Clone, Default)]
pub struct State {
    /// 前の夜の読み始めの時刻 (ISO、時差つき)
    pub through: String,
    /// パス → 中身の文字
    pub artifacts: HashMap<String, String>,
    /// `artifacts`・`through`・`version` 以外の項目 (AI の件数の控えなど)。書くときにそのまま戻す
    pub extra: Map<String, Value>,
}

/// 読みながら照合の値を数える
struct HashingReader<R> {
    inner: R,
    hash: Sha256,
    failed: bool,
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.inner.read(buf) {
            Ok(n) => {
                self.hash.update(&buf[..n]);
                Ok(n)
            }
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }
}

/// 書きながら照合の値を数える
struct HashingWriter<W> {
    inner: W,
    hash: Sha256,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// 書く中身 (`version`・`through` などの項目のあとに `artifacts`)。中身の文字は借りたまま書く
struct Encoded<'a> {
    head: &'a Map<String, Value>,
    artifacts: &'a BTreeMap<&'a str, &'a String>,
}

impl serde::Serialize for Encoded<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(self.head.len() + 1))?;
        for (k, v) in self.head {
            if k != "artifacts" {
                m.serialize_entry(k, v)?;
            }
        }
        m.serialize_entry("artifacts", self.artifacts)?;
        m.end()
    }
}

/// `CS_日次状態` を読む。Python と同じ確かめで、合わなければ止める
pub fn decode(t: &Table) -> Result<State, String> {
    let col = |n: &str| t.cols.iter().position(|c| c == n);
    let (Some(pi), Some(si), Some(di)) = (col("part"), col("sha256"), col("data")) else {
        return Err(format!("{STATE_TABLE}: 列が足りません"));
    };
    let mut parts: Vec<(i64, &str, &str)> = Vec::new();
    for r in &t.rows {
        let p = r
            .get(pi)
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|p| p.fract() == 0.0)
            .ok_or_else(|| format!("{STATE_TABLE}: 番号が読めません"))?;
        parts.push((
            p as i64,
            r.get(si).map(String::as_str).unwrap_or(""),
            r.get(di).map(String::as_str).unwrap_or(""),
        ));
    }
    parts.sort_by_key(|p| p.0);
    if parts.is_empty() || parts.iter().enumerate().any(|(i, p)| p.0 != i as i64) {
        return Err(format!("{STATE_TABLE}: 途中が欠けています"));
    }
    let joined: String = parts.iter().map(|p| p.2).collect();
    let packed = base64::engine::general_purpose::STANDARD
        .decode(joined.as_bytes())
        .map_err(|_| format!("{STATE_TABLE}: 読めません"))?;
    drop(joined);
    // 展開した中身 (200MB を超える) を一度に持たない。読みながら照合の値を数え、読み終えてから確かめる
    let mut reader = HashingReader {
        inner: flate2::read::GzDecoder::new(&packed[..]),
        hash: Sha256::new(),
        failed: false,
    };
    let parsed: Result<Value, _> = serde_json::from_reader(&mut reader);
    if reader.failed {
        return Err(format!("{STATE_TABLE}: 展開できません"));
    }
    // 中身の後ろに残りがあっても照合の値に入れる (Python は全体の sha256)
    let mut rest = Vec::new();
    if reader.read_to_end(&mut rest).is_err() || reader.failed {
        return Err(format!("{STATE_TABLE}: 展開できません"));
    }
    let digest = hex(&reader.hash.finalize());
    if parts.iter().any(|p| p.1.trim() != digest) {
        return Err(format!("{STATE_TABLE}: 照合の値が合いません"));
    }
    let v = parsed.map_err(|_| format!("{STATE_TABLE}: 中身が読めません"))?;
    let Value::Object(mut m) = v else {
        return Err(format!("{STATE_TABLE}: 中身の形が違います"));
    };
    if m.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(format!("{STATE_TABLE}: 版が違います"));
    }
    let through = m
        .get("through")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if chrono::DateTime::parse_from_rfc3339(&through).is_err() {
        return Err(format!("{STATE_TABLE}: 時刻に時差がありません"));
    }
    let mut artifacts = HashMap::new();
    if let Some(Value::Object(a)) = m.remove("artifacts") {
        for (k, v) in a {
            if !ARTIFACTS.contains(&k.as_str()) {
                return Err(format!(
                    "{STATE_TABLE}: 決まった一覧に無いファイルがあります"
                ));
            }
            let Value::String(s) = v else {
                return Err(format!("{STATE_TABLE}: ファイルの中身が文字でありません"));
            };
            artifacts.insert(k, s);
        }
    }
    if REQUIRED.iter().any(|r| !artifacts.contains_key(*r)) {
        return Err(format!("{STATE_TABLE}: 必ず要るファイルがそろっていません"));
    }
    m.remove("version");
    m.remove("through");
    Ok(State {
        through,
        artifacts,
        extra: m,
    })
}

/// 状態を `CS_日次状態` の行にする (Python の `encode_state`。gzip の時刻は 0)
pub fn encode(st: &State) -> Result<Table, String> {
    let mut m = Map::new();
    m.insert("version".into(), Value::from(1));
    m.insert("through".into(), Value::String(st.through.clone()));
    let arts: BTreeMap<&str, &String> = ARTIFACTS
        .iter()
        .filter_map(|k| st.artifacts.get(*k).map(|v| (*k, v)))
        .collect();
    if st
        .artifacts
        .keys()
        .any(|k| !ARTIFACTS.contains(&k.as_str()))
    {
        return Err(format!(
            "{STATE_TABLE}: 決まった一覧に無いファイルは書けません"
        ));
    }
    if REQUIRED.iter().any(|r| !st.artifacts.contains_key(*r)) {
        return Err(format!("{STATE_TABLE}: 必ず要るファイルがそろっていません"));
    }
    for (k, v) in &st.extra {
        m.entry(k.clone()).or_insert_with(|| v.clone());
    }
    // 中身の文字を複製せず、書きながら圧縮して照合の値を数える (200MB を超える JSON を一度に持たない)。
    // 並びは決まった一覧の順 (Python は読んだ順。中身の比べ方には影響しない)
    let out = Encoded {
        head: &m,
        artifacts: &arts,
    };
    let gz = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::default());
    let mut w = HashingWriter {
        inner: gz,
        hash: Sha256::new(),
    };
    serde_json::to_writer(&mut w, &out).map_err(|e| e.to_string())?;
    let digest = hex(&w.hash.finalize());
    let packed = base64::engine::general_purpose::STANDARD
        .encode(w.inner.finish().map_err(|e| e.to_string())?);
    let rows = packed
        .as_bytes()
        .chunks(PART_CHARS)
        .enumerate()
        .map(|(i, c)| {
            vec![
                i.to_string(),
                digest.clone(),
                String::from_utf8_lossy(c).into_owned(),
            ]
        })
        .collect();
    Ok(Table {
        cols: vec!["part".into(), "sha256".into(), "data".into()],
        rows,
    })
}

/// ファイルの中身を読む口 (メモリの表と、一時ファイルの両方で使う)
pub trait ArtGet {
    fn art(&self, k: &str) -> Option<String>;
}

impl ArtGet for HashMap<String, String> {
    fn art(&self, k: &str) -> Option<String> {
        self.get(k).cloned()
    }
}

/// 前の夜の中身を置く一時フォルダの名前の頭 (落ちたあとに残ったものを次の回で消すため)
const TMP_PREFIX: &str = "hrhr-consulting-sync-";

/// 次の夜へ渡すファイルを、メモリでなく手元の一時フォルダに置く (中身は 200MB を超えるため)。
/// フォルダは本人だけが読める作りで、手放したとき (失敗・取り消しを含む) に消える。
/// 顧客の情報が入るので、プロセスが落ちて残った分は `clean_stale` が次の回の始めに消す
#[derive(Debug)]
pub struct Arts {
    dir: tempfile::TempDir,
    have: std::sync::Mutex<std::collections::BTreeSet<String>>,
}

impl Arts {
    pub fn new() -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix(TMP_PREFIX)
            .tempdir()
            .map_err(|_| "一時フォルダを作れません".to_string())?;
        Ok(Self {
            dir,
            have: Default::default(),
        })
    }

    fn path(&self, k: &str) -> std::path::PathBuf {
        self.dir.path().join(k.replace('/', "__"))
    }

    pub fn contains(&self, k: &str) -> bool {
        self.have
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(k)
    }

    pub fn keys(&self) -> Vec<String> {
        self.have
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn get(&self, k: &str) -> Option<String> {
        if !self.contains(k) {
            return None;
        }
        std::fs::read_to_string(self.path(k)).ok()
    }

    pub fn put(&self, k: &str, v: &str) -> Result<(), String> {
        std::fs::write(self.path(k), v).map_err(|_| format!("{k} を一時フォルダに書けません"))?;
        self.have
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(k.to_string());
        Ok(())
    }

    /// メモリの表から作る (テストと、ほかの段の入口用)
    pub fn from_map(m: HashMap<String, String>) -> Result<Self, String> {
        let a = Self::new()?;
        for (k, v) in m {
            a.put(&k, &v)?;
        }
        Ok(a)
    }
}

impl ArtGet for Arts {
    fn art(&self, k: &str) -> Option<String> {
        self.get(k)
    }
}

/// 1 行ずつの文字を手元の一時ファイルに書き、鍵ごとに位置だけを持つ (鍵の順に並ぶ)。
/// 一時ファイルを作れない・書けない・読めないときは、その行をメモリに持つ。手放すとファイルは消える
#[derive(Debug, Default)]
pub struct LineStore {
    file: Option<std::sync::Mutex<(tempfile::TempDir, std::fs::File, u64)>>,
    at: BTreeMap<String, LineAt>,
    broken: std::sync::atomic::AtomicBool,
}

#[derive(Debug)]
enum LineAt {
    File(u64, u32),
    Mem(Box<str>),
}

impl LineStore {
    pub fn new() -> Self {
        let file = Arts::new().ok().and_then(|a| {
            let f = std::fs::OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .open(a.dir.path().join("lines"))
                .ok()?;
            Some(std::sync::Mutex::new((a.dir, f, 0)))
        });
        Self {
            file,
            at: BTreeMap::new(),
            broken: Default::default(),
        }
    }

    /// 一時ファイルから読めなかった行があったか (あった回は、その行を使った結果を書かない)
    pub fn broken(&self) -> bool {
        self.broken.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn insert(&mut self, k: String, line: &str) {
        use std::io::{Seek, SeekFrom, Write};
        let put = self.file.as_ref().and_then(|m| {
            let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
            let (_, f, end) = &mut *g;
            let len = u32::try_from(line.len()).ok()?;
            f.seek(SeekFrom::Start(*end)).ok()?;
            f.write_all(line.as_bytes()).ok()?;
            let off = *end;
            *end += u64::from(len);
            Some(LineAt::File(off, len))
        });
        let at = put.unwrap_or_else(|| LineAt::Mem(line.into()));
        self.at.insert(k, at);
    }

    pub fn remove(&mut self, k: &str) {
        self.at.remove(k);
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.at.retain(|k, _| keep(k));
    }

    pub fn get(&self, k: &str) -> Option<String> {
        use std::io::{Read, Seek, SeekFrom};
        let (off, len) = match self.at.get(k)? {
            LineAt::Mem(s) => return Some(s.to_string()),
            LineAt::File(off, len) => (*off, *len),
        };
        let read = || {
            let m = self.file.as_ref()?;
            let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
            let f = &mut g.1;
            f.seek(SeekFrom::Start(off)).ok()?;
            let mut buf = vec![0; len as usize];
            f.read_exact(&mut buf).ok()?;
            String::from_utf8(buf).ok()
        };
        let got = read();
        if got.is_none() {
            self.broken
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        got
    }

    /// 鍵の順に、1 行ずつ改行を付けてつなぐ (読めない行があれば None)
    pub fn joined(&self) -> Option<String> {
        let mut out = String::new();
        for k in self.at.keys() {
            out.push_str(&self.get(k)?);
            out.push('\n');
        }
        Some(out)
    }
}

/// 段が作った次の回へのファイル (パス → 中身)。1MB を超えるものはできた時点で一時フォルダに書き、
/// メモリに持たない (一時フォルダを作れない・書けないときはメモリに持つ)。手放すと一時フォルダは消える
#[derive(Debug, Default)]
pub struct OutArts {
    mem: BTreeMap<String, String>,
    files: Option<Arts>,
    spilled: std::collections::BTreeSet<String>,
}

const SPILL_BYTES: usize = 1 << 20;

impl OutArts {
    pub fn insert(&mut self, k: String, v: String) {
        if v.len() > SPILL_BYTES {
            if self.files.is_none() {
                self.files = Arts::new().ok();
            }
            if let Some(f) = &self.files {
                if f.put(&k, &v).is_ok() {
                    self.mem.remove(&k);
                    self.spilled.insert(k);
                    return;
                }
            }
        }
        self.spilled.remove(&k);
        self.mem.insert(k, v);
    }

    pub fn len(&self) -> usize {
        self.mem.len() + self.spilled.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn keys(&self) -> Vec<String> {
        let mut k: Vec<String> = self.mem.keys().chain(&self.spilled).cloned().collect();
        k.sort();
        k
    }

    pub fn get(&self, k: &str) -> Option<String> {
        if let Some(v) = self.mem.get(k) {
            return Some(v.clone());
        }
        if self.spilled.contains(k) {
            return self.files.as_ref().and_then(|f| f.get(k));
        }
        None
    }

    /// 全部をメモリの表にする (突き合わせの書き出し用)
    pub fn to_map(&self) -> BTreeMap<String, String> {
        self.keys()
            .into_iter()
            .filter_map(|k| self.get(&k).map(|v| (k, v)))
            .collect()
    }
}

impl ArtGet for OutArts {
    fn art(&self, k: &str) -> Option<String> {
        self.get(k)
    }
}

/// 前の回が落ちて残した一時フォルダを消す (12 時間より古いもの)
pub fn clean_stale() {
    let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        if !name.to_string_lossy().starts_with(TMP_PREFIX) {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d > std::time::Duration::from_secs(12 * 3600));
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// 一時フォルダに置いた状態
#[derive(Debug)]
pub struct FileState {
    pub through: String,
    pub arts: Arts,
    pub extra: Map<String, Value>,
}

/// `CS_日次状態` を読み、ファイルを 1 つずつ一時フォルダに書く (全部を一度にメモリに持たない)。
/// 確かめは `decode` と同じ
pub fn decode_to_files(t: &Table) -> Result<FileState, String> {
    use serde::de::{DeserializeSeed, MapAccess, Visitor};
    let (parts, packed) = unpack(t)?;
    let arts = Arts::new()?;

    struct Files<'a>(&'a Arts);
    impl<'de> Visitor<'de> for Files<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("ファイルの表")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<(), A::Error> {
            use serde::de::Error;
            while let Some(k) = m.next_key::<String>()? {
                if !ARTIFACTS.contains(&k.as_str()) {
                    return Err(A::Error::custom("unknown"));
                }
                let v: Value = m.next_value()?;
                let Value::String(v) = v else {
                    return Err(A::Error::custom("not_string"));
                };
                self.0.put(&k, &v).map_err(A::Error::custom)?;
            }
            Ok(())
        }
    }
    impl<'de> DeserializeSeed<'de> for Files<'_> {
        type Value = ();
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_map(self)
        }
    }
    struct Top<'a>(&'a Arts);
    impl<'de> Visitor<'de> for Top<'_> {
        type Value = Map<String, Value>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("状態")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
            let mut out = Map::new();
            while let Some(k) = m.next_key::<String>()? {
                if k == "artifacts" {
                    m.next_value_seed(Files(self.0))?;
                } else {
                    let v: Value = m.next_value()?;
                    out.insert(k, v);
                }
            }
            Ok(out)
        }
    }
    impl<'de> DeserializeSeed<'de> for Top<'_> {
        type Value = Map<String, Value>;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_map(self)
        }
    }

    let mut reader = std::io::BufReader::new(HashingReader {
        inner: flate2::read::GzDecoder::new(&packed[..]),
        hash: Sha256::new(),
        failed: false,
    });
    let mut de = serde_json::Deserializer::from_reader(&mut reader);
    let parsed = Top(&arts)
        .deserialize(&mut de)
        .and_then(|m| de.end().map(|_| m));
    drop(de);
    let mut rest = Vec::new();
    if reader.read_to_end(&mut rest).is_err() || reader.get_ref().failed {
        return Err(format!("{STATE_TABLE}: 展開できません"));
    }
    let digest = hex(&reader.into_inner().hash.finalize());
    if parts.iter().any(|p| p.trim() != digest) {
        return Err(format!("{STATE_TABLE}: 照合の値が合いません"));
    }
    let mut m = parsed.map_err(|e| {
        let e = e.to_string();
        if e.contains("unknown") {
            format!("{STATE_TABLE}: 決まった一覧に無いファイルがあります")
        } else if e.contains("not_string") {
            format!("{STATE_TABLE}: ファイルの中身が文字でありません")
        } else {
            format!("{STATE_TABLE}: 中身が読めません")
        }
    })?;
    if m.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(format!("{STATE_TABLE}: 版が違います"));
    }
    let through = m
        .get("through")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if chrono::DateTime::parse_from_rfc3339(&through).is_err() {
        return Err(format!("{STATE_TABLE}: 時刻に時差がありません"));
    }
    if REQUIRED.iter().any(|r| !arts.contains(r)) {
        return Err(format!("{STATE_TABLE}: 必ず要るファイルがそろっていません"));
    }
    m.remove("version");
    m.remove("through");
    Ok(FileState {
        through,
        arts,
        extra: m,
    })
}

/// 一時フォルダの中身から `CS_日次状態` の行を作る。ファイルは 1 つずつ読んで書く
pub fn encode_files(
    through: &str,
    extra: &Map<String, Value>,
    arts: &Arts,
) -> Result<Table, String> {
    struct FileMap<'a>(&'a Arts);
    impl serde::Serialize for FileMap<'_> {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            use serde::ser::{Error, SerializeMap};
            let mut m = s.serialize_map(None)?;
            for k in ARTIFACTS {
                if let Some(v) = self.0.get(k) {
                    m.serialize_entry(k, &v)?;
                } else if self.0.contains(k) {
                    return Err(S::Error::custom("一時フォルダのファイルが読めません"));
                }
            }
            m.end()
        }
    }
    struct Out<'a> {
        through: &'a str,
        extra: &'a Map<String, Value>,
        arts: FileMap<'a>,
    }
    impl serde::Serialize for Out<'_> {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut m = s.serialize_map(None)?;
            m.serialize_entry("version", &1)?;
            m.serialize_entry("through", self.through)?;
            for (k, v) in self.extra {
                if !["version", "through", "artifacts"].contains(&k.as_str()) {
                    m.serialize_entry(k, v)?;
                }
            }
            m.serialize_entry("artifacts", &self.arts)?;
            m.end()
        }
    }
    if arts.keys().iter().any(|k| !ARTIFACTS.contains(&k.as_str())) {
        return Err(format!(
            "{STATE_TABLE}: 決まった一覧に無いファイルは書けません"
        ));
    }
    if REQUIRED.iter().any(|r| !arts.contains(r)) {
        return Err(format!("{STATE_TABLE}: 必ず要るファイルがそろっていません"));
    }
    pack(&Out {
        through,
        extra,
        arts: FileMap(arts),
    })
}

/// 書きながら圧縮して照合の値を数え、`CS_日次状態` の行にする
fn pack(v: &impl serde::Serialize) -> Result<Table, String> {
    let gz = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::default());
    let mut w = HashingWriter {
        inner: std::io::BufWriter::new(gz),
        hash: Sha256::new(),
    };
    serde_json::to_writer(&mut w, v).map_err(|e| e.to_string())?;
    let digest = hex(&w.hash.finalize());
    let gz = w.inner.into_inner().map_err(|e| e.to_string())?;
    let packed =
        base64::engine::general_purpose::STANDARD.encode(gz.finish().map_err(|e| e.to_string())?);
    let rows = packed
        .as_bytes()
        .chunks(PART_CHARS)
        .enumerate()
        .map(|(i, c)| {
            vec![
                i.to_string(),
                digest.clone(),
                String::from_utf8_lossy(c).into_owned(),
            ]
        })
        .collect();
    Ok(Table {
        cols: vec!["part".into(), "sha256".into(), "data".into()],
        rows,
    })
}

/// 行を並べて base64 を外す。(行ごとの照合の値, 圧縮した中身)
fn unpack(t: &Table) -> Result<(Vec<String>, Vec<u8>), String> {
    let col = |n: &str| t.cols.iter().position(|c| c == n);
    let (Some(pi), Some(si), Some(di)) = (col("part"), col("sha256"), col("data")) else {
        return Err(format!("{STATE_TABLE}: 列が足りません"));
    };
    let mut parts: Vec<(i64, &str, &str)> = Vec::new();
    for r in &t.rows {
        let p = r
            .get(pi)
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|p| p.fract() == 0.0)
            .ok_or_else(|| format!("{STATE_TABLE}: 番号が読めません"))?;
        parts.push((
            p as i64,
            r.get(si).map(String::as_str).unwrap_or(""),
            r.get(di).map(String::as_str).unwrap_or(""),
        ));
    }
    parts.sort_by_key(|p| p.0);
    if parts.is_empty() || parts.iter().enumerate().any(|(i, p)| p.0 != i as i64) {
        return Err(format!("{STATE_TABLE}: 途中が欠けています"));
    }
    let mut packed = Vec::new();
    {
        // 行の base64 を 1 行ずつ外す (つないだ文字を持たない)。40,000 文字は 4 の倍数なので行の境で切れる
        let mut carry = String::new();
        for p in &parts {
            carry.push_str(p.2);
            let cut = carry.len() / 4 * 4;
            let chunk = base64::engine::general_purpose::STANDARD
                .decode(&carry.as_bytes()[..cut])
                .map_err(|_| format!("{STATE_TABLE}: 読めません"))?;
            packed.extend(chunk);
            carry.drain(..cut);
        }
        if !carry.is_empty() {
            return Err(format!("{STATE_TABLE}: 読めません"));
        }
    }
    Ok((parts.iter().map(|p| p.1.to_string()).collect(), packed))
}

/// 1 行 1 つの JSON (Python の `save_lines`)
pub fn lines<'a>(rows: impl IntoIterator<Item = &'a Value>) -> String {
    rows.into_iter().map(|r| format!("{r}\n")).collect()
}

/// `lines(records(t).iter())` と同じ文字を、1 行ずつ作って足す (全部の行の JSON を一度に持たない)
pub fn record_lines(t: &Table) -> String {
    let mut out = String::new();
    for r in &t.rows {
        let v = Value::Object(
            t.cols
                .iter()
                .zip(r.iter())
                .map(|(c, v)| (c.clone(), Value::String(v.clone())))
                .collect(),
        );
        out.push_str(&v.to_string());
        out.push('\n');
    }
    out
}

/// 表の行を「列名 → 値」の JSON にする (Python がシートの元にするファイルの形)
pub fn records(t: &Table) -> Vec<Value> {
    t.rows
        .iter()
        .map(|r| {
            Value::Object(
                t.cols
                    .iter()
                    .zip(r.iter())
                    .map(|(c, v)| (c.clone(), Value::String(v.clone())))
                    .collect(),
            )
        })
        .collect()
}

/// 読み取りの失敗で外した取引が 1 件も無かった夜のあとの `read_retry.json`
/// (Python の `read_retry.begin` → `finish` を外した取引なしで通したもの)。
/// HR_HR の夜の更新は読み取りに失敗したら段ごとやり直すか止めるので、外した取引を残さない
pub fn read_retry_after_clean_night(
    previous: Option<&str>,
    since: &str,
    night: &str,
) -> Result<String, String> {
    let mut m = match previous {
        None => Map::new(),
        Some(t) => match serde_json::from_str::<Value>(t) {
            Ok(Value::Object(m)) => m,
            _ => return Err("read_retry.json が読めません".into()),
        },
    };
    m.insert("pending".into(), Value::Object(Map::new()));
    m.insert("excluded".into(), Value::Array(Vec::new()));
    m.insert("since".into(), Value::String(since.into()));
    m.insert("night".into(), Value::String(night.into()));
    m.insert("failures".into(), Value::Object(Map::new()));
    m.insert("retired".into(), Value::Object(Map::new()));
    m.insert("retired_now".into(), Value::Object(Map::new()));
    Ok(Value::Object(m).to_string())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> State {
        let mut artifacts = HashMap::new();
        for k in REQUIRED {
            artifacts.insert(k.to_string(), "{}".to_string());
        }
        artifacts.insert(ARTIFACTS[8].to_string(), "{\"uuid\":\"u\"}\n".into());
        let mut extra = Map::new();
        extra.insert("budget_day".into(), Value::from("2026-12-24"));
        State {
            through: "2026-12-24T03:00:00+09:00".into(),
            artifacts,
            extra,
        }
    }

    #[test]
    fn 書いた状態は同じ中身で読み戻せる() {
        let t = encode(&sample()).unwrap();
        let back = decode(&t).unwrap();
        assert_eq!(back.through, "2026-12-24T03:00:00+09:00");
        assert_eq!(back.artifacts, sample().artifacts);
        assert_eq!(
            back.extra.get("budget_day"),
            Some(&Value::from("2026-12-24"))
        );
    }

    #[test]
    fn 行ごとに作る表の行の文字は全部を値にしてから作る文字と同じ() {
        let t = Table {
            cols: vec!["a".into(), "b".into()],
            rows: vec![
                vec!["1".into(), "x\"y".into()],
                vec!["日本".into(), String::new()],
            ],
        };
        assert_eq!(record_lines(&t), lines(records(&t).iter()));
    }

    #[test]
    fn 行の控えは一時ファイルに置いても鍵の順に同じ文字で読める() {
        let mut s = LineStore::new();
        s.insert("b".into(), "{\"id\":\"b\"}");
        s.insert("a".into(), "{\"id\":\"a\",\"t\":\"日本\"}");
        s.insert("c".into(), "{}");
        s.insert("b".into(), "{\"id\":\"b2\"}");
        s.remove("c");
        s.retain(|k| k != "z");
        assert_eq!(s.get("b").as_deref(), Some("{\"id\":\"b2\"}"));
        assert_eq!(s.get("c"), None);
        assert_eq!(
            s.joined().as_deref(),
            Some("{\"id\":\"a\",\"t\":\"日本\"}\n{\"id\":\"b2\"}\n")
        );
        assert!(!s.broken());
    }

    #[test]
    fn 一時フォルダに置く読み書きはメモリの読み書きと同じ中身になる() {
        // 1 行に入りきらない大きさ (行をまたぐ base64 を 1 行ずつ外せるか)
        let mut st = sample();
        let mut x: u64 = 7;
        let noisy: String = (0..120_000)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                char::from(b'a' + ((x >> 33) % 26) as u8)
            })
            .collect();
        st.artifacts
            .insert(ARTIFACTS[19].to_string(), format!("{noisy}\n\"引用\"\n"));
        let t = encode(&st).unwrap();
        assert!(t.rows.len() > 1);
        let fs = decode_to_files(&t).unwrap();
        assert_eq!(fs.through, st.through);
        assert_eq!(fs.extra.get("budget_day"), st.extra.get("budget_day"));
        for (k, v) in &st.artifacts {
            assert_eq!(fs.arts.get(k).as_ref(), Some(v), "{k}");
        }
        assert_eq!(fs.arts.keys().len(), st.artifacts.len());
        // 一時フォルダから書いたものを、メモリの読み方で読む
        let t2 = encode_files(&fs.through, &fs.extra, &fs.arts).unwrap();
        let back = decode(&t2).unwrap();
        assert_eq!(back.artifacts, st.artifacts);
        assert_eq!(back.extra.get("budget_day"), st.extra.get("budget_day"));
        // 照合の値が違えば止める。手放したら一時フォルダは消える
        let mut bad = t;
        bad.rows[0][1] = "0".repeat(64);
        assert!(decode_to_files(&bad).unwrap_err().contains("照合"));
        let dir = fs.arts.dir.path().to_path_buf();
        assert!(dir.exists());
        drop(fs);
        assert!(!dir.exists());
    }

    #[test]
    fn 照合の値_欠け_必ず要るファイルが合わなければ止める() {
        let mut t = encode(&sample()).unwrap();
        t.rows[0][1] = "0".repeat(64);
        assert!(decode(&t).unwrap_err().contains("照合"));

        let mut big = sample();
        // 縮みにくい中身 (簡単な乱数) で 1 行に入りきらない大きさにする
        let mut x: u64 = 1;
        let noisy: String = (0..200_000)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                char::from(b'a' + ((x >> 33) % 26) as u8)
            })
            .collect();
        big.artifacts.insert(ARTIFACTS[22].into(), noisy);
        let mut t = encode(&big).unwrap();
        assert!(t.rows.len() > 1);
        t.rows.remove(0);
        assert!(decode(&t).unwrap_err().contains("欠け"));

        let mut few = sample();
        few.artifacts.remove(REQUIRED[2]);
        assert!(encode(&few).is_err());

        let mut odd = sample();
        odd.artifacts.insert("other/file.json".into(), "{}".into());
        assert!(encode(&odd).is_err());
    }
}
