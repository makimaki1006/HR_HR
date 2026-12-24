//! 書き出した CSV を、見る人（メンバー・ユニット・全体）ごとのディレクトリに分ける（RL21）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL21-export-views.md`
//!       `docs/rikurozi_ops/tasks/RL28-views-members-with-rows.md`（行のある人だけ・照合は管理向けだけ）
//! 決定: `docs/architecture/rikurozi-ops-jan-mock-plan.md` §5 の項目 6（2026-12-18 オーナー:
//! メンバーは自分、ユニット長は配下、管理は全体。案 C ではシートを見る人ごとに分ける）、
//! §5 の項目 25・26（2026-12-19 オーナー、仮: 行の無いメンバーのフォルダは作らない。
//! HubSpot に記録が無い日が多い人の一覧は、まず管理向けだけに出す）
//!
//! - 見せる範囲は DB の所属（`ops_unit_memberships`）から決める。対応表を差し替えれば、
//!   コードを変えずに本当のユニットで分かれる。
//! - 分け方はファイル名ではなく **列**（`scope_type`/`scope_id`・`member_id`）で決める。
//!   RL22・RL23 の書き出しも同じ決まりで分かれる。
//! - メンバーのフォルダは、メンバーのフォルダに置く決まりのファイルに行のある人だけ作る（RL28）。
//!   `as_of` の所属があっても行の無い人はフォルダも `index.csv` の行も作らない。
//! - 設定 `views.manage_only_files` にあるファイル名のファイルは `all/` にだけ置く（RL28）。
//! - DB には書かない（読み取り専用で開いた接続で動く。設定も読むだけ）。
//! - `views/index.csv` には人の名前が入る。書き出しは手元にだけ置き、リポジトリ・PR に貼らない。
//! - 行は元の CSV の 1 行の文字列をそのまま書く（読み直して書き直さない。引用符・小数の書き方を変えない）。
//! - RL38（2026-12-21 オーナー決定: 1 月は管理用とユニット長用だけ貼る。メンバー用は作らない）:
//!   設定 `views.member_folders` が `0`（既定）なら `members/` を作らず、`index.csv` にもメンバーの行を出さない。
//!   `1` で RL28 の作りに戻る。設定の名前は設計役の案（オーナー未合意）。

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use super::consumption::parse_day;
use super::db::sqlite_reason;
use super::summary_export::csv_line;
use super::views_overview;
use super::views_wide;

/// 分けた結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewsExport {
    /// 作ったメンバーのディレクトリの数。
    pub members: usize,
    /// 作ったユニットのディレクトリの数。
    pub units: usize,
    /// 読んだ CSV の数。
    pub files: usize,
}

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// 一覧のファイル名。
const INDEX_FILE: &str = "index.csv";
const INDEX_HEADER: &str = "view_type,view_id,display_name,unit_id,role";

/// 出力先のディレクトリの名前。
const ALL_DIR: &str = "all";
const UNITS_DIR: &str = "units";
const MEMBERS_DIR: &str = "members";

/// 分け方を決める見出しの列と値。
const COLUMN_SCOPE_TYPE: &str = "scope_type";
const COLUMN_SCOPE_ID: &str = "scope_id";
const COLUMN_MEMBER_ID: &str = "member_id";
const SCOPE_MEMBER: &str = "member";
const SCOPE_UNIT: &str = "unit";

/// どのディレクトリにも同じ中身で置くファイル（数え方の説明で、人の数を含まない）。
const METRICS_FILE: &str = "metrics.csv";

/// 設定 `views.manage_only_files` のキー（RL28）。`all/` にだけ置くファイルの名前（カンマ区切り）。
const KEY_MANAGE_ONLY_FILES: &str = "views.manage_only_files";

/// 設定 `views.member_folders` のキー（RL38）。`1` でメンバーのフォルダを作る・`0` で作らない。
const KEY_MEMBER_FOLDERS: &str = "views.member_folders";

/// ファイルごとの分け方（見出しの列で決める。上から順に最初に当たるもの）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// ファイル名が設定 `views.manage_only_files` にある（`all/` にだけ置く。RL28）。
    ManageOnly,
    /// `scope_type` と `scope_id` がある。
    Scope,
    /// `member_id` がある。
    MemberId,
    /// ファイル名が `metrics.csv`。
    Metrics,
    /// どれでもない（`all/` にだけ置く）。
    AllOnly,
}

/// 1 行が誰の行か（`all/` のほかにどのディレクトリに入るか）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum RowTarget {
    /// メンバー 1 人の行（`scope_id` か `member_id` の値）。
    Member(String),
    /// ユニットの行（`scope_id` の値）。
    Unit(String),
    /// どちらにも入らない行（`department` の行・ID が空の行）。
    None,
}

/// 読んだ 1 つの CSV。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceFile {
    /// ファイル名（元のまま）。
    name: String,
    /// 見出しの行（元の文字列）。
    header: String,
    rule: Rule,
    rows: Vec<SourceRow>,
}

/// 読んだ 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceRow {
    /// 元の CSV の 1 行の文字列。
    text: String,
    target: RowTarget,
}

/// 1 つの出力ファイルの中身。
///
/// `views_wide.rs`（RL31）からも使うので `pub(super)`（中身と意味は変えない）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Content {
    /// 見出しの行（元の CSV の 1 行目）。
    pub(super) header: String,
    /// 行（元の CSV の 1 行の文字列）。
    pub(super) rows: Vec<String>,
}

/// 出力先 1 つぶんの、ファイル名 → 中身。
pub(super) type Files = BTreeMap<String, Content>;

/// 書くもの（出力先ごと）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) all: Files,
    /// `unit_id` → ファイル。
    pub(super) units: BTreeMap<String, Files>,
    /// `member_id` → ファイル。
    pub(super) members: BTreeMap<String, Files>,
}

/// `in_dir` の直下のサブディレクトリにある CSV を、見る人ごとのディレクトリに分けて `out_dir` に書く。
///
/// - `as_of` は `YYYY-MM-DD`（形が違えばエラー）。DB には書かない。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
///   `out_dir` が `in_dir` の中にあるときもエラー。
/// - 設定 `views.manage_only_files` の行が無ければエラー（`init-db` を流す）。値の形が違えばエラー。
/// - 途中でエラーになったら、書きかけのものを消す（`export-summary` と同じ）。
/// - 出力は `all/`・`units/<unit_id>/`・`members/<member_id>/` と `index.csv`。
///   ユニットのフォルダには `members_wide.csv` も置く（RL31）。
///   どのフォルダにも `overview.csv` を置く（RL32）。
///   ファイルは UTF-8・先頭に BOM・行の区切りは `\n`。
pub fn export_views(
    conn: &Connection,
    in_dir: &Path,
    as_of: &str,
    out_dir: &Path,
) -> Result<ViewsExport> {
    // 形が違えば、読む前に止める。
    let as_of = parse_day(as_of)?.format("%Y-%m-%d").to_string();

    // 出力先は何か読む前に確かめる（何かあればエラーで、何も書かない）。
    check_out_dir(out_dir)?;
    check_not_inside(out_dir, in_dir)?;

    // 読む（ここでエラーになっても、まだ何も書いていない）。
    let manage_only = read_manage_only_files(conn)?;
    let member_folders = read_member_folders(conn)?;
    let units = read_units(conn, &as_of)?;
    let member_units = read_memberships(conn, &as_of)?;
    let members_in_db = read_members(conn)?;
    let sources = read_sources(in_dir, &manage_only)?;
    let mut plan = build_plan(&sources, &units, &member_units)?;
    // メンバーのフォルダを作らない（RL38）。ユニット・全体のフォルダの中身は変わらない
    // （行はユニットの所属で入れているので、メンバーのフォルダが無くてもユニットに入る）。
    // メンバーの ID の検査（build_plan の中）は作らないときも通す。設定を 1 に戻す前に不備に気づけるように。
    if !member_folders {
        plan.members.clear();
    }
    // どのフォルダにも、主な数だけのまとめを足す（RL32。入力のファイルだけから作る）。
    // ここでエラーになっても、まだ何も書いていない。
    views_overview::add_overview(&mut plan, &as_of)?;
    // ユニットのフォルダに、配下のメンバーを列に並べた横長の表を足す（RL31）。
    // ここでエラーになっても、まだ何も書いていない。
    views_wide::add_members_wide(&mut plan)?;
    let index = index_content(&plan, &units, &member_units, &members_in_db);

    // 書く。途中で失敗したら、書きかけたものを消す（自分で作ったディレクトリも消す）。
    let created_dir = !out_dir.exists();
    if let Err(e) = write_all(out_dir, &plan, &index) {
        remove_written(out_dir, created_dir);
        return Err(e);
    }

    Ok(ViewsExport {
        members: plan.members.len(),
        units: plan.units.len(),
        files: sources.len(),
    })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 見出しの列から分け方を決める（上から順に最初に当たるもの）。
///
/// 設定 `views.manage_only_files` にあるファイル名は、列より先に当たる（RL28）。
fn rule_of(name: &str, header: &[String], manage_only: &BTreeSet<String>) -> Rule {
    let has = |column: &str| header.iter().any(|field| field == column);
    if manage_only.contains(name) {
        Rule::ManageOnly
    } else if has(COLUMN_SCOPE_TYPE) && has(COLUMN_SCOPE_ID) {
        Rule::Scope
    } else if has(COLUMN_MEMBER_ID) {
        Rule::MemberId
    } else if name == METRICS_FILE {
        Rule::Metrics
    } else {
        Rule::AllOnly
    }
}

/// 1 行の行き先（`all/` のほかにどのディレクトリに入るか）。
fn row_target(
    rule: Rule,
    record: &csv::StringRecord,
    scope_type_index: Option<usize>,
    scope_id_index: Option<usize>,
    member_id_index: Option<usize>,
) -> RowTarget {
    let field = |index: Option<usize>| index.and_then(|i| record.get(i)).unwrap_or("");
    match rule {
        Rule::Scope => {
            let scope_type = field(scope_type_index);
            let scope_id = field(scope_id_index);
            if scope_id.is_empty() {
                RowTarget::None
            } else if scope_type == SCOPE_MEMBER {
                RowTarget::Member(scope_id.to_string())
            } else if scope_type == SCOPE_UNIT {
                RowTarget::Unit(scope_id.to_string())
            } else {
                // `department` の行などは `all/` にだけ入る。
                RowTarget::None
            }
        }
        Rule::MemberId => {
            let member_id = field(member_id_index);
            if member_id.is_empty() {
                RowTarget::None
            } else {
                RowTarget::Member(member_id.to_string())
            }
        }
        // 管理向けだけのファイル・数え方の説明・どれでもないファイルは `all/` にだけ入る。
        Rule::ManageOnly | Rule::Metrics | Rule::AllOnly => RowTarget::None,
    }
}

/// 読む CSV から、見る人の集まりと、出力先ごとの行を決める。
///
/// - メンバー: 読んだ CSV の、メンバーのフォルダに置く決まりのファイル（`scope_type`/`scope_id` か
///   `member_id` で分けるファイル。管理向けだけのファイルと `metrics.csv` は除く）に、そのメンバーの行が
///   1 行以上ある人だけ（`member_id` の順。RL28）。`as_of` の所属があっても行の無い人はフォルダを作らない。
/// - ユニット: `as_of` に有効な `ops_units`（`unit_id` の順）。行が無くても見出しだけで作る。
/// - 当てはまる行が 0 でも、置く決まりのファイルは見出しだけで書く。
fn build_plan(
    sources: &[SourceFile],
    units: &[(String, String)],
    member_units: &BTreeMap<String, String>,
) -> Result<Plan> {
    let mut member_ids: BTreeSet<String> = BTreeSet::new();
    // ID → 最初に見つかった CSV のファイル名（エラーの文に添える）。
    let mut origins: BTreeMap<String, String> = BTreeMap::new();
    for source in sources {
        // メンバーのフォルダに置く決まりのファイルだけが行の数え方に入る（RL28）。
        if !matches!(source.rule, Rule::Scope | Rule::MemberId) {
            continue;
        }
        for row in &source.rows {
            if let RowTarget::Member(member_id) = &row.target {
                member_ids.insert(member_id.clone());
                origins
                    .entry(member_id.clone())
                    .or_insert_with(|| source.name.clone());
            }
        }
    }
    // ディレクトリ名にできない ID と、大文字と小文字だけ違う ID はエラーで止める（仕様書 §3）。
    // フォルダを作るメンバーの集まりだけに対して行う（`as_of` の所属だけの人・DB にだけある ID は
    // ディレクトリを作らないので検査に入れない。RL28）。ユニットの ID の検査は RL21 のまま。
    check_ids(&member_ids, &origins)?;
    let unit_ids: BTreeSet<String> = units.iter().map(|(unit_id, _)| unit_id.clone()).collect();
    check_ids(&unit_ids, &BTreeMap::new())?;

    let mut plan = Plan {
        all: Files::new(),
        units: BTreeMap::new(),
        members: BTreeMap::new(),
    };
    for member_id in &member_ids {
        plan.members.insert(member_id.clone(), Files::new());
    }
    for (unit_id, _) in units {
        plan.units.insert(unit_id.clone(), Files::new());
    }

    for source in sources {
        let empty = || Content {
            header: source.header.clone(),
            rows: Vec::new(),
        };
        // 置く決まりのファイルは、当てはまる行が 0 でも見出しだけで書く。
        plan.all.insert(source.name.clone(), empty());
        match source.rule {
            Rule::Scope | Rule::MemberId | Rule::Metrics => {
                for files in plan.members.values_mut() {
                    files.insert(source.name.clone(), empty());
                }
                for files in plan.units.values_mut() {
                    files.insert(source.name.clone(), empty());
                }
            }
            // 管理向けだけのファイルと、どれでもないファイルは `all/` にだけ置く（RL28・RL21）。
            Rule::ManageOnly | Rule::AllOnly => {}
        }

        for row in &source.rows {
            if let Some(content) = plan.all.get_mut(&source.name) {
                content.rows.push(row.text.clone());
            }
            if source.rule == Rule::Metrics {
                // 数え方の説明は、どのディレクトリにも同じ中身で置く。
                for files in plan.members.values_mut() {
                    if let Some(content) = files.get_mut(&source.name) {
                        content.rows.push(row.text.clone());
                    }
                }
                for files in plan.units.values_mut() {
                    if let Some(content) = files.get_mut(&source.name) {
                        content.rows.push(row.text.clone());
                    }
                }
                continue;
            }
            match &row.target {
                RowTarget::Member(member_id) => {
                    if let Some(content) = plan
                        .members
                        .get_mut(member_id)
                        .and_then(|files| files.get_mut(&source.name))
                    {
                        content.rows.push(row.text.clone());
                    }
                    // ユニットには、`as_of` の所属で入れる。
                    if let Some(unit_id) = member_units.get(member_id) {
                        if let Some(content) = plan
                            .units
                            .get_mut(unit_id)
                            .and_then(|files| files.get_mut(&source.name))
                        {
                            content.rows.push(row.text.clone());
                        }
                    }
                }
                RowTarget::Unit(unit_id) => {
                    if let Some(content) = plan
                        .units
                        .get_mut(unit_id)
                        .and_then(|files| files.get_mut(&source.name))
                    {
                        content.rows.push(row.text.clone());
                    }
                }
                // 管理向けだけのファイルの行・`department` の行・ID が空の行は `all/` にだけ入る。
                RowTarget::None => {}
            }
        }
    }
    Ok(plan)
}

/// `index.csv` の中身（`all` → ユニット → メンバーの順）。
fn index_content(
    plan: &Plan,
    units: &[(String, String)],
    member_units: &BTreeMap<String, String>,
    members_in_db: &BTreeMap<String, (String, String)>,
) -> Content {
    let mut rows = Vec::with_capacity(1 + units.len() + plan.members.len());
    rows.push(csv_line(&["all", "", "", "", ""]));
    for (unit_id, name) in units {
        rows.push(csv_line(&["unit", unit_id, name, unit_id, ""]));
    }
    for member_id in plan.members.keys() {
        // `ops_members` に無いメンバー（CSV にだけ出てくる ID）は名前と役割を空にする。
        let (display_name, role) = members_in_db
            .get(member_id)
            .map(|(name, role)| (name.as_str(), role.as_str()))
            .unwrap_or(("", ""));
        let unit_id = member_units
            .get(member_id)
            .map(String::as_str)
            .unwrap_or("");
        rows.push(csv_line(&[
            "member",
            member_id,
            display_name,
            unit_id,
            role,
        ]));
    }
    Content {
        header: INDEX_HEADER.to_string(),
        rows,
    }
}

/// ディレクトリ名に使う ID の検査。
///
/// - ディレクトリ名にできない ID（空・`.`・`..`・区切り文字）はエラー（出力先の外に作らない）。
/// - 大文字と小文字だけ違う ID（`M-001` と `m-001`）は、macOS・Windows のファイルシステムで
///   同じディレクトリに重なるのでエラー（別の人の行が混ざる）。
/// - エラーの文に ID そのものは出さない（出どころの CSV のファイル名だけ）。
///
/// `origins` は ID → 最初に見つかった CSV のファイル名（ユニットの ID は空のマップを渡す）。
fn check_ids(ids: &BTreeSet<String>, origins: &BTreeMap<String, String>) -> Result<()> {
    // 小文字にそろえた ID → 最初の ID。
    let mut folded: BTreeMap<String, &str> = BTreeMap::new();
    for id in ids {
        let origin = origins.get(id).map(String::as_str).unwrap_or("");
        let note = if origin.is_empty() {
            String::new()
        } else {
            format!("（{origin}）")
        };
        if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\', '\0']) {
            bail!("ID にディレクトリ名にできない文字があります{note}");
        }
        let key = id.to_lowercase();
        match folded.get(&key) {
            Some(first) if *first != id.as_str() => {
                bail!("大文字と小文字だけ違う ID が重なっています{note}");
            }
            Some(_) => {}
            None => {
                folded.insert(key, id.as_str());
            }
        }
    }
    Ok(())
}

/// 出力先の検査。存在しないか、空のディレクトリなら良い。何かあればエラー。
fn check_out_dir(out_dir: &Path) -> Result<()> {
    if !out_dir.exists() {
        return Ok(());
    }
    if !out_dir.is_dir() {
        bail!("出力先がディレクトリではありません");
    }
    let mut entries = fs::read_dir(out_dir).map_err(|_| anyhow!("出力先を読めません"))?;
    if entries.next().is_some() {
        bail!("出力先が空ではありません");
    }
    Ok(())
}

/// `out_dir` が `in_dir` の中にあるならエラー（読むファイルの上に出力先を作らない）。
fn check_not_inside(out_dir: &Path, in_dir: &Path) -> Result<()> {
    let in_real = fs::canonicalize(in_dir).map_err(|_| anyhow!("入力ディレクトリがありません"))?;
    if resolve(out_dir)?.starts_with(&in_real) {
        bail!("出力先が入力ディレクトリの中にあります");
    }
    Ok(())
}

/// 存在しないパスも解決する: 存在するいちばん近い親を `canonicalize` して、残りを足す。
fn resolve(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path).map_err(|_| anyhow!("出力先を確認できません"))?;
    let mut rest: Vec<OsString> = Vec::new();
    let mut current = absolute.as_path();
    loop {
        if let Ok(real) = fs::canonicalize(current) {
            let mut resolved = real;
            for part in rest.iter().rev() {
                resolved.push(part);
            }
            return Ok(resolved);
        }
        let name = current
            .file_name()
            .ok_or_else(|| anyhow!("出力先を確認できません"))?;
        rest.push(name.to_os_string());
        current = current
            .parent()
            .ok_or_else(|| anyhow!("出力先を確認できません"))?;
    }
}

// ---------------------------------------------------------------------------
// DB を読む
// ---------------------------------------------------------------------------

/// 設定 `views.manage_only_files` の値（`all/` にだけ置くファイルの名前。RL28）。
///
/// - 行が無ければエラー（`init-db` を流す）。DB は読み取り専用のまま（読むだけ）。
/// - 値はカンマで分け、前後の空白を除く。空の要素は無視する。空の値なら「管理向けだけのファイルは無い」。
/// - 要素に `/`・`\` が入っているか、`.csv` で終わらなければエラー。
/// - 設定に書いたファイルが入力に無くてもエラーにしない。
fn read_manage_only_files(conn: &Connection) -> Result<BTreeSet<String>> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_MANAGE_ONLY_FILES],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| {
            anyhow!(
                "設定 {KEY_MANAGE_ONLY_FILES} を読めません（{}）",
                sqlite_reason(&e)
            )
        })?;
    let value = value.ok_or_else(|| {
        anyhow!("設定 {KEY_MANAGE_ONLY_FILES} がありません。init-db を流してください")
    })?;
    parse_manage_only_files(&value)
}

/// 設定 `views.member_folders` の値（RL38）。行が無ければエラー（`init-db` を流す）。`0`/`1` でなければエラー。
fn read_member_folders(conn: &Connection) -> Result<bool> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_MEMBER_FOLDERS],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| {
            anyhow!(
                "設定 {KEY_MEMBER_FOLDERS} を読めません（{}）",
                sqlite_reason(&e)
            )
        })?;
    match value.as_deref() {
        Some("1") => Ok(true),
        Some("0") => Ok(false),
        Some(_) => bail!("設定 {KEY_MEMBER_FOLDERS} の形が違います（0 か 1 で指定してください）"),
        None => bail!("設定 {KEY_MEMBER_FOLDERS} がありません。init-db を流してください"),
    }
}

/// 設定 `views.manage_only_files` の値を、ファイル名の集まりにする（純粋な計算）。
fn parse_manage_only_files(value: &str) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for part in value.split(',') {
        let name = part.trim();
        if name.is_empty() {
            continue;
        }
        if name.contains(['/', '\\']) || !name.ends_with(".csv") {
            bail!("設定 {KEY_MANAGE_ONLY_FILES} にファイル名でない値があります");
        }
        names.insert(name.to_string());
    }
    Ok(names)
}

/// `as_of` に有効なユニット（`unit_id` の順）。
fn read_units(conn: &Connection, as_of: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn
        .prepare(
            "SELECT unit_id, name FROM ops_units
              WHERE active_from <= ?1 AND (active_to IS NULL OR ?1 < active_to)
              ORDER BY unit_id",
        )
        .map_err(|e| anyhow!("ユニットを読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map(params![as_of], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| anyhow!("ユニットを読めません（{}）", sqlite_reason(&e)))?;
    let mut units = Vec::new();
    for row in rows {
        units.push(row.map_err(|e| anyhow!("ユニットを読めません（{}）", sqlite_reason(&e)))?);
    }
    Ok(units)
}

/// `as_of` に有効な所属（メンバー → ユニット）。
///
/// 期間の重なりは表のトリガーで拒んでいるので、1 人に 1 つ。万一 2 つあれば `unit_id` の小さい方。
fn read_memberships(conn: &Connection, as_of: &str) -> Result<BTreeMap<String, String>> {
    let mut stmt = conn
        .prepare(
            "SELECT member_id, unit_id FROM ops_unit_memberships
              WHERE valid_from <= ?1 AND (valid_to IS NULL OR ?1 < valid_to)
              ORDER BY member_id, unit_id",
        )
        .map_err(|e| anyhow!("所属を読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map(params![as_of], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| anyhow!("所属を読めません（{}）", sqlite_reason(&e)))?;
    let mut memberships = BTreeMap::new();
    for row in rows {
        let (member_id, unit_id) =
            row.map_err(|e| anyhow!("所属を読めません（{}）", sqlite_reason(&e)))?;
        memberships.entry(member_id).or_insert(unit_id);
    }
    Ok(memberships)
}

/// メンバーの名前と役割（`ops_members`）。
fn read_members(conn: &Connection) -> Result<BTreeMap<String, (String, String)>> {
    let mut stmt = conn
        .prepare("SELECT member_id, display_name, role FROM ops_members ORDER BY member_id")
        .map_err(|e| anyhow!("メンバーを読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map(params![], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| anyhow!("メンバーを読めません（{}）", sqlite_reason(&e)))?;
    let mut members = BTreeMap::new();
    for row in rows {
        let (member_id, display_name, role) =
            row.map_err(|e| anyhow!("メンバーを読めません（{}）", sqlite_reason(&e)))?;
        members.insert(member_id, (display_name, role));
    }
    Ok(members)
}

// ---------------------------------------------------------------------------
// CSV を読む
// ---------------------------------------------------------------------------

/// `in_dir` の直下のサブディレクトリにある `*.csv` を全部読む。
///
/// - サブディレクトリの名前の順、同じ中はファイル名の順。
/// - `in_dir` 直下のファイルと、2 段より深いものは読まない。
/// - 同じファイル名が 2 つのサブディレクトリにあればエラー。CSV が 1 つも無ければエラー。
fn read_sources(in_dir: &Path, manage_only: &BTreeSet<String>) -> Result<Vec<SourceFile>> {
    let mut sub_dirs: Vec<PathBuf> = Vec::new();
    let entries = fs::read_dir(in_dir).map_err(|_| anyhow!("入力ディレクトリを読めません"))?;
    for entry in entries {
        let entry = entry.map_err(|_| anyhow!("入力ディレクトリを読めません"))?;
        let path = entry.path();
        if path.is_dir() {
            sub_dirs.push(path);
        }
    }
    sub_dirs.sort();

    let mut sources: Vec<SourceFile> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for dir in sub_dirs {
        let entries = fs::read_dir(&dir).map_err(|_| anyhow!("入力ディレクトリを読めません"))?;
        let mut files: Vec<PathBuf> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|_| anyhow!("入力ディレクトリを読めません"))?;
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("csv") {
                files.push(path);
            }
        }
        files.sort();
        for path in files {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| anyhow!("ファイル名が UTF-8 ではありません"))?
                .to_string();
            if !seen.insert(name.clone()) {
                bail!("同じ名前のファイルが 2 つあります（{name}）");
            }
            sources.push(read_source(&path, &name, manage_only)?);
        }
    }
    if sources.is_empty() {
        bail!("読む CSV がありません");
    }
    Ok(sources)
}

/// 1 つの CSV を読む（先頭の BOM は外す。1 行目は見出し。行の文字列は元のまま）。
fn read_source(path: &Path, name: &str, manage_only: &BTreeSet<String>) -> Result<SourceFile> {
    let bytes = fs::read(path).map_err(|_| anyhow!("CSV を読めません（{name}）"))?;
    let text =
        String::from_utf8(bytes).map_err(|_| anyhow!("CSV が UTF-8 ではありません（{name}）"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text.as_str());

    // 見出しも 1 つの行として読む（行の文字列をそのまま書くため）。
    // 引用符の中のカンマを 1 列として読むのは csv クレートに任せる。
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(text.as_bytes());

    // （行の始め、行の終わり、欄）の並び。空行は csv クレートが読み飛ばす。
    let mut lines: Vec<(u64, u64, csv::StringRecord)> = Vec::new();
    loop {
        let mut record = csv::StringRecord::new();
        let more = reader
            .read_record(&mut record)
            .map_err(|_| anyhow!("CSV を読めません（{name}）"))?;
        if !more {
            break;
        }
        let start = record
            .position()
            .map(|position| position.byte())
            .ok_or_else(|| anyhow!("CSV を読めません（{name}）"))?;
        lines.push((start, reader.position().byte(), record));
    }

    let Some((header_start, header_end, header_record)) = lines.first() else {
        bail!("CSV に見出しがありません（{name}）");
    };
    let header_fields: Vec<String> = header_record.iter().map(str::to_string).collect();
    let header = raw_line(text, *header_start, *header_end, name)?.to_string();
    let rule = rule_of(name, &header_fields, manage_only);
    let index_of = |column: &str| header_fields.iter().position(|field| field == column);
    let scope_type_index = index_of(COLUMN_SCOPE_TYPE);
    let scope_id_index = index_of(COLUMN_SCOPE_ID);
    let member_id_index = index_of(COLUMN_MEMBER_ID);

    let mut rows = Vec::with_capacity(lines.len().saturating_sub(1));
    for (start, end, record) in lines.iter().skip(1) {
        rows.push(SourceRow {
            text: raw_line(text, *start, *end, name)?.to_string(),
            target: row_target(
                rule,
                record,
                scope_type_index,
                scope_id_index,
                member_id_index,
            ),
        });
    }

    Ok(SourceFile {
        name: name.to_string(),
        header,
        rule,
        rows,
    })
}

/// 元の CSV の 1 行の文字列（読み飛ばした空行と行末の改行は外す。引用符の中の改行は残る）。
fn raw_line<'a>(text: &'a str, start: u64, end: u64, name: &str) -> Result<&'a str> {
    let range = || -> Option<&'a str> {
        let start = usize::try_from(start).ok()?;
        let end = usize::try_from(end).ok()?;
        text.get(start..end)
    };
    let line = range().ok_or_else(|| anyhow!("CSV を読めません（{name}）"))?;
    Ok(line.trim_matches(|c| c == '\r' || c == '\n'))
}

// ---------------------------------------------------------------------------
// ファイルを書く
// ---------------------------------------------------------------------------

/// `all/`・`units/`・`members/` と `index.csv` を書く。
fn write_all(out_dir: &Path, plan: &Plan, index: &Content) -> Result<()> {
    write_files(&out_dir.join(ALL_DIR), &plan.all)?;
    write_dirs(&out_dir.join(UNITS_DIR), &plan.units)?;
    write_dirs(&out_dir.join(MEMBERS_DIR), &plan.members)?;

    fs::write(out_dir.join(INDEX_FILE), to_bytes(index))
        .map_err(|_| anyhow!("ファイルを書き込めません"))
}

/// `units/`・`members/` の下（ID のディレクトリごと）。
fn write_dirs(dir: &Path, dirs: &BTreeMap<String, Files>) -> Result<()> {
    for (id, files) in dirs {
        write_files(&dir.join(id), files)?;
    }
    Ok(())
}

/// 1 つのディレクトリに、ファイル名の順に書く。
fn write_files(dir: &Path, files: &Files) -> Result<()> {
    fs::create_dir_all(dir).map_err(|_| anyhow!("出力先を作成できません"))?;
    for (name, content) in files {
        fs::write(dir.join(name), to_bytes(content))
            .map_err(|_| anyhow!("ファイルを書き込めません"))?;
    }
    Ok(())
}

/// BOM + 見出し + 行（行の区切りは `\n`）。
fn to_bytes(content: &Content) -> Vec<u8> {
    let mut body = String::new();
    body.push_str(&content.header);
    body.push('\n');
    for row in &content.rows {
        body.push_str(row);
        body.push('\n');
    }
    let mut bytes = Vec::with_capacity(BOM.len() + body.len());
    bytes.extend_from_slice(BOM);
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

/// 書きかけたものを消す（`out_dir` を自分で作ったなら、それも消す）。
fn remove_written(out_dir: &Path, created_dir: bool) {
    let _ = fs::remove_file(out_dir.join(INDEX_FILE));
    for dir in [ALL_DIR, UNITS_DIR, MEMBERS_DIR] {
        let _ = fs::remove_dir_all(out_dir.join(dir));
    }
    if created_dir {
        let _ = fs::remove_dir(out_dir);
    }
}
