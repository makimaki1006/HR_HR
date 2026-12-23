//! 部署分けの表（管理が作る FS・BPO・CS の 3 区分）を CSV から取り込む（RL38）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL38-jan-scope-narrowing.md`
//! 決定: 2026-12-21 オーナー決定（部署分けが入るまで比べる値を止める。管理が 3 区分の表を作って入れる。
//!       現場には頼まない）。`docs/architecture/rikurozi-ops-jan-mock-plan.md` §5 の項目 37。
//!       CSV の形・人への結び方・結べない行の扱い・出力の形は設計役の案（オーナー未合意）。
//!
//! - 表 `ops_benchmark_departments` は比べる値（RL35 の `benchmarks.csv`）の部署にだけ使う。
//!   予実のビュー・ユニットの部署は変えない。
//! - 取り込みは表を **丸ごと入れ替える**（1 トランザクション。どこかでエラーなら何も変えない）。
//! - エラー文には入力の値を出さない（ファイル名・行番号・理由だけ）。

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::path::Path;

use super::db::sqlite_reason;
use super::time;

/// 取り込んだ結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DepartmentsImport {
    /// 読んだ行の数（見出しと空行を除く）。
    pub rows: usize,
    /// 表に入れた人の数。
    pub members: usize,
    /// 人に結べなかった行の数（対応表に無い ID・`ops_members` に無い `member_id`）。
    pub unresolved: usize,
    pub fs: usize,
    pub bpo: usize,
    pub cs: usize,
}

impl DepartmentsImport {
    /// CLI の出力の 1 行。
    pub fn to_line(&self) -> String {
        format!(
            "rows={} members={} unresolved={} fs={} bpo={} cs={}",
            self.rows, self.members, self.unresolved, self.fs, self.bpo, self.cs
        )
    }
}

/// 見出し（この順・この名前）。
const HEADER: [&str; 3] = ["source", "external_id", "department"];
/// `source` の値。`member` は `external_id` が `member_id`。ほかは `ops_member_identities` の `source`。
const SOURCES: [&str; 3] = ["member", "hubspot_owner", "zoom_phone_user"];
const DEPARTMENTS: [&str; 3] = ["fs", "bpo", "cs"];

/// エラー文に出すファイル名（入力のパスは出さない）。
const FILE_LABEL: &str = "部署分けの表";

/// 1 行（空白を除いた欄）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DepartmentRow {
    pub line: usize,
    pub source: String,
    pub external_id: String,
    pub department: String,
}

/// 部署分けの表を取り込む（表を丸ごと入れ替える）。
///
/// - `now` は UTC の `YYYY-MM-DDTHH:MM:SSZ`（`imported_at` に入れる。形が違えばエラー）。
/// - 結べない行は飛ばして `unresolved` に数える。同じ人に違う部署が出たらエラー。
pub fn import_departments(
    conn: &mut Connection,
    csv: &Path,
    now: &str,
) -> Result<DepartmentsImport> {
    time::parse_utc(now)?;
    let bytes = std::fs::read(csv).map_err(|_| anyhow!("{FILE_LABEL}を読めません"))?;
    let text =
        String::from_utf8(bytes).map_err(|_| anyhow!("{FILE_LABEL}が UTF-8 ではありません"))?;
    let rows = parse_rows(&text)?;

    let tx = conn
        .transaction()
        .map_err(|e| anyhow!("部署分けの表を書けません（{}）", sqlite_reason(&e)))?;
    let mut summary = DepartmentsImport {
        rows: rows.len(),
        ..DepartmentsImport::default()
    };
    // member_id → (部署, 最初の行番号)
    let mut resolved: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for row in &rows {
        let Some(member_id) = resolve_member(&tx, row)? else {
            summary.unresolved += 1;
            continue;
        };
        match resolved.get(&member_id) {
            Some((department, _)) if *department == row.department => {}
            Some(_) => bail!(
                "{FILE_LABEL}の {} 行目: 同じ人に違う部署があります",
                row.line
            ),
            None => {
                resolved.insert(member_id, (row.department.clone(), row.line));
            }
        }
    }

    tx.execute("DELETE FROM ops_benchmark_departments", [])
        .map_err(|e| anyhow!("部署分けの表を書けません（{}）", sqlite_reason(&e)))?;
    for (member_id, (department, _)) in &resolved {
        tx.execute(
            "INSERT INTO ops_benchmark_departments (member_id, department, imported_at)
             VALUES (?1, ?2, ?3)",
            params![member_id, department, now],
        )
        .map_err(|e| anyhow!("部署分けの表を書けません（{}）", sqlite_reason(&e)))?;
        match department.as_str() {
            "fs" => summary.fs += 1,
            "bpo" => summary.bpo += 1,
            _ => summary.cs += 1,
        }
    }
    summary.members = resolved.len();
    tx.commit()
        .map_err(|e| anyhow!("部署分けの表を書けません（{}）", sqlite_reason(&e)))?;
    Ok(summary)
}

/// CSV の文字列を行にする（純粋な計算）。
///
/// - 先頭の BOM は外す。1 行目は見出しで、`source,external_id,department`（前後の空白は無視）でなければエラー。
/// - 空行（欄が 1 つ以下で空白だけ）は読み飛ばす。欄の数が違う・空の欄・知らない値はエラー。
pub(crate) fn parse_rows(text: &str) -> Result<Vec<DepartmentRow>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers = reader
        .headers()
        .map_err(|_| anyhow!("{FILE_LABEL}の 1 行目: 見出しを読めません"))?;
    let actual: Vec<&str> = headers.iter().map(str::trim).collect();
    if actual.as_slice() != HEADER {
        bail!(
            "{FILE_LABEL}の 1 行目: 見出しが違います（{} にしてください）",
            HEADER.join(",")
        );
    }

    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|e| {
            let line = e.position().map(|p| p.line()).unwrap_or(0);
            anyhow!("{FILE_LABEL}の {line} 行目: 読めません")
        })?;
        let line = record.position().map(|p| p.line()).unwrap_or(0) as usize;
        if record.len() <= 1 && record.iter().all(|cell| cell.trim().is_empty()) {
            continue;
        }
        if record.len() != HEADER.len() {
            bail!("{FILE_LABEL}の {line} 行目: 欄の数が違います");
        }
        let cell = |i: usize| record.get(i).unwrap_or("").trim().to_string();
        let (source, external_id, department) = (cell(0), cell(1), cell(2));
        if source.is_empty() || external_id.is_empty() || department.is_empty() {
            bail!("{FILE_LABEL}の {line} 行目: 空の欄があります");
        }
        if !SOURCES.contains(&source.as_str()) {
            bail!(
                "{FILE_LABEL}の {line} 行目: source が違います（{} のどれか）",
                SOURCES.join("・")
            );
        }
        if !DEPARTMENTS.contains(&department.as_str()) {
            bail!(
                "{FILE_LABEL}の {line} 行目: department が違います（{} のどれか）",
                DEPARTMENTS.join("・")
            );
        }
        rows.push(DepartmentRow {
            line,
            source,
            external_id,
            department,
        });
    }
    Ok(rows)
}

/// 1 行を人（`member_id`）に結ぶ。結べなければ `None`。
fn resolve_member(conn: &Connection, row: &DepartmentRow) -> Result<Option<String>> {
    let reason = |e: rusqlite::Error| anyhow!("人を読めません（{}）", sqlite_reason(&e));
    if row.source == "member" {
        return conn
            .query_row(
                "SELECT member_id FROM ops_members WHERE member_id = ?1",
                params![row.external_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(reason);
    }
    conn.query_row(
        "SELECT i.member_id FROM ops_member_identities i
           JOIN ops_members m ON m.member_id = i.member_id
          WHERE i.source = ?1 AND i.external_id = ?2",
        params![row.source, row.external_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(reason)
}

/// 比べる値に使う部署（`member_id` → 部署）。
pub(crate) fn read_departments(conn: &Connection) -> Result<BTreeMap<String, String>> {
    let reason = |e: rusqlite::Error| anyhow!("部署分けの表を読めません（{}）", sqlite_reason(&e));
    let mut stmt = conn
        .prepare("SELECT member_id, department FROM ops_benchmark_departments")
        .map_err(reason)?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(reason)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (member_id, department) = row.map_err(reason)?;
        out.insert(member_id, department);
    }
    Ok(out)
}

/// 部署分けの表の人のうち、今の対応表（`ops_member_identities`）に 1 行も無い人の数（RL38b）。
///
/// 組織の対応表を入れ直して `member_id` が変わったときに、表が古い ID を指したまま残っていることに気づくため。
pub(crate) fn count_stale(conn: &Connection) -> Result<usize> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM ops_benchmark_departments d \
             WHERE NOT EXISTS (SELECT 1 FROM ops_member_identities i WHERE i.member_id = d.member_id)",
            [],
            |row| row.get(0),
        )
        .map_err(|e| anyhow!("部署分けの表を読めません（{}）", sqlite_reason(&e)))?;
    Ok(usize::try_from(count).unwrap_or(0))
}
