//! 組織の対応表・月の目標・暦を、表（CSV）から取り込む。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL10-org-import.md`
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.1
//!
//! 入力は手元の CSV だけ（外部サービスにはつながらない）。
//! エラーに出るのはファイル名・行番号・理由コードだけ（セルの値＝名前・メールは出さない）。
//!
//! 構成:
//! - 純粋な計算（CSV の形・値・メール・月・暦・raw の読み方）: DB を使わない。単体テストで確かめる。
//! - DB への読み書き: 取り込み・付け直し・暦は 1 トランザクション。途中で失敗したら何も残さない。
//!
//! メールは対応を作るのに使うだけで、DB には保存しない。

use anyhow::{anyhow, bail, Result};
use chrono::{Datelike, NaiveDate, Weekday};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use super::db;
use super::summary_export::csv_line;

// ---------------------------------------------------------------------------
// 公開する型
// ---------------------------------------------------------------------------

/// `import_org` の結果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OrgImportSummary {
    /// `units.csv` の行数。
    pub units: usize,
    /// `members.csv` の行数。
    pub members: usize,
    /// `memberships.csv` の行数。
    pub memberships: usize,
    /// メールで結んだ行の数（手で結んだ行と重なったものは数えない）。
    pub identities_email: usize,
    /// `identities.csv` の行数。
    pub identities_manual: usize,
    /// `exclusions.csv` の行数。
    pub exclusions: usize,
    /// `targets.csv` の行数。
    pub targets: usize,
    /// DB にいて `members.csv` に無いメンバーの数（消さない）。
    pub members_not_in_file: usize,
    /// `members.csv` のうち `hubspot_owner` の対応が 1 つも無い人の数。
    pub members_without_hubspot: usize,
    /// `members.csv` のうち `zoom_phone_user` の対応が 1 つも無い人の数。
    pub members_without_zoom: usize,
    /// `hubspot_owners.csv` のうち有効で、対応表にも除外にも無い担当の数。
    pub owners_unmapped: usize,
    /// `zoom_phone_users.csv` のうち、対応表にも除外にも無いユーザーの数。
    pub zoom_users_unmapped: usize,
}

impl OrgImportSummary {
    /// CLI の 1 行目（`key=value` を空白区切り）。
    pub fn to_line(&self) -> String {
        format!(
            "units={} members={} memberships={} identities_email={} identities_manual={} \
             exclusions={} targets={} members_not_in_file={} members_without_hubspot={} \
             members_without_zoom={} owners_unmapped={} zoom_users_unmapped={}",
            self.units,
            self.members,
            self.memberships,
            self.identities_email,
            self.identities_manual,
            self.exclusions,
            self.targets,
            self.members_not_in_file,
            self.members_without_hubspot,
            self.members_without_zoom,
            self.owners_unmapped,
            self.zoom_users_unmapped
        )
    }
}

/// `resolve_members` の結果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolveSummary {
    /// 人を付け直した `ops_deal_roles` の行数。
    pub roles: usize,
    /// 担当を付け直した取引の数。
    pub deals: usize,
    /// 人を付け直した活動（通話）の数。
    pub activities: usize,
    /// 消した `ops_call_matches` の行数。
    pub matches_removed: usize,
}

impl ResolveSummary {
    /// CLI の 1 行目。
    pub fn to_line(&self) -> String {
        format!(
            "roles={} deals={} activities={} matches_removed={}",
            self.roles, self.deals, self.activities, self.matches_removed
        )
    }
}

/// 付け直しのあとに流す既存のサブコマンド（CLI の 2 行目）。
pub const RESOLVE_NEXT_STEPS: &str =
    "次に derive-events・match-calls・detect-batches を流してください";

/// `fill_calendar` の結果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalendarSummary {
    /// 入れた日の数。
    pub days: usize,
    /// そのうち営業日の数。
    pub business_days: usize,
    /// 範囲の外にあった休日の行数。
    pub holidays_outside: usize,
}

impl CalendarSummary {
    /// CLI の 1 行目。
    pub fn to_line(&self) -> String {
        format!(
            "days={} business_days={} holidays_outside={}",
            self.days, self.business_days, self.holidays_outside
        )
    }
}

/// `provisional_org` の結果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProvisionalSummary {
    /// `members.csv` の行数。
    pub members: usize,
    /// 担当者に結んだ Zoom のユーザー数。
    pub zoom_matched: usize,
    /// 担当者と結ばれず `zp-` のメンバーになった Zoom のユーザー数。
    pub zoom_only: usize,
}

impl ProvisionalSummary {
    /// CLI の 1 行目。
    pub fn to_line(&self) -> String {
        format!(
            "members={} zoom_matched={} zoom_only={}",
            self.members, self.zoom_matched, self.zoom_only
        )
    }
}

// ---------------------------------------------------------------------------
// 入力の決まり
// ---------------------------------------------------------------------------

const UNITS: &str = "units.csv";
const MEMBERS: &str = "members.csv";
const MEMBERSHIPS: &str = "memberships.csv";
const IDENTITIES: &str = "identities.csv";
const EXCLUSIONS: &str = "exclusions.csv";
const TARGETS: &str = "targets.csv";
const HUBSPOT_OWNERS: &str = "hubspot_owners.csv";
const ZOOM_PHONE_USERS: &str = "zoom_phone_users.csv";
const HOLIDAYS: &str = "holidays.csv";

const UNITS_HEADER: &[&str] = &["unit_id", "name", "department", "active_from", "active_to"];
const MEMBERS_HEADER: &[&str] = &[
    "member_id",
    "display_name",
    "email",
    "role",
    "department",
    "cohort",
    "joined_on",
    "left_on",
];
const MEMBERSHIPS_HEADER: &[&str] = &["member_id", "unit_id", "valid_from", "valid_to"];
const IDENTITIES_HEADER: &[&str] = &["source", "external_id", "member_id"];
const EXCLUSIONS_HEADER: &[&str] = &["source", "external_id", "reason"];
const TARGETS_HEADER: &[&str] = &["month", "scope_type", "scope_id", "metric", "target_value"];
const OWNERS_HEADER: &[&str] = &["owner_id", "email", "archived"];
const ZOOM_USERS_HEADER: &[&str] = &["user_id", "email", "department"];
const HOLIDAYS_HEADER: &[&str] = &["day", "note"];

const DEPARTMENTS: &[&str] = &["fs", "bpo", "cs"];
const ROLES: &[&str] = &["player", "unit_lead", "manager"];
const IDENTITY_SOURCES: &[&str] = &["hubspot_owner", "zoom_phone_user", "zoom_user", "google"];
const EXCLUSION_SOURCES: &[&str] = &["hubspot_owner", "zoom_phone_user"];
const EXCLUSION_REASONS: &[&str] = &["pool", "other_department", "shared", "other"];
const SCOPE_TYPES: &[&str] = &["member", "unit", "department"];

/// 暦に入れる月の上限（`from_month` と `to_month` を含めて）。
const MAX_MONTHS: usize = 24;

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 組織の対応表・月の目標を、1 つのディレクトリの CSV から取り込む。
///
/// - 全部を 1 トランザクションで行う。どこかでエラーになったら何も変えない。
/// - メールは対応を作るのに使うだけで、DB には入れない。
/// - 既存のメンバーは消さない（取引・活動が参照しているため）。
pub fn import_org(conn: &mut Connection, dir: &Path) -> Result<OrgImportSummary> {
    // ファイルを全部読んでから書き込む（読めないファイルがあれば、DB は触らない）。
    let units = read_required(dir, UNITS, UNITS_HEADER)?;
    let members = read_required(dir, MEMBERS, MEMBERS_HEADER)?;
    let memberships = read_required(dir, MEMBERSHIPS, MEMBERSHIPS_HEADER)?;
    let manual = read_table(dir, IDENTITIES, IDENTITIES_HEADER, false)?;
    let exclusions = read_table(dir, EXCLUSIONS, EXCLUSIONS_HEADER, false)?;
    let targets = read_table(dir, TARGETS, TARGETS_HEADER, false)?;
    let owners = read_table(dir, HUBSPOT_OWNERS, OWNERS_HEADER, false)?;
    let zoom_users = read_table(dir, ZOOM_PHONE_USERS, ZOOM_USERS_HEADER, false)?;

    let inputs = Inputs {
        units: &units,
        members: &members,
        memberships: &memberships,
        manual: manual.as_ref(),
        exclusions: exclusions.as_ref(),
        targets: targets.as_ref(),
        owners: owners.as_ref(),
        zoom_users: zoom_users.as_ref(),
    };

    let tx = conn.transaction()?;
    let summary = import_into(&tx, &inputs)?;
    tx.commit()?;
    Ok(summary)
}

/// 取り込み済みのデータの人を、対応表に合わせて付け直す（1 トランザクション）。
///
/// - `ops_deal_roles`・`ops_deals`・`ops_activities` の人を付け直す。
/// - 人が変わった活動の `ops_call_matches` は消す（RL03 の取り込みと同じ扱い）。
/// - 出来事・配布の回は直さない（あとで `derive-events`・`match-calls`・`detect-batches` を流す）。
pub fn resolve_members(conn: &mut Connection) -> Result<ResolveSummary> {
    let tx = conn.transaction()?;
    let identities = load_identities(&tx)?;
    let mut summary = ResolveSummary::default();

    resolve_roles(&tx, &identities, &mut summary)?;
    resolve_deals(&tx, &identities, &mut summary)?;
    resolve_activities(&tx, &identities, &mut summary)?;

    tx.commit()?;
    Ok(summary)
}

/// 暦（営業日）を入れる。`from_month`〜`to_month`（`YYYY-MM`、24 か月まで）の各日を UPSERT する。
///
/// - 土日は `is_business_day = 0`。
/// - `holidays` の CSV（列 `day,note`）にある日は `0` で `note` にその値。
/// - ほかは `1` で `note` は NULL。
/// - 範囲の外の休日の行は数えるだけ（`holidays_outside`）。
pub fn fill_calendar(
    conn: &mut Connection,
    from_month: &str,
    to_month: &str,
    holidays: Option<&Path>,
) -> Result<CalendarSummary> {
    let from = parse_month(from_month)
        .ok_or_else(|| anyhow!("月の形が違います（YYYY-MM で指定してください）"))?;
    let to = parse_month(to_month)
        .ok_or_else(|| anyhow!("月の形が違います（YYYY-MM で指定してください）"))?;
    if from > to {
        bail!("月の範囲が逆です（from <= to で指定してください）");
    }
    let months = month_span(from, to);
    if months.len() > MAX_MONTHS {
        bail!("月の範囲が広すぎます（{MAX_MONTHS} か月まで）");
    }

    let holiday_rows = match holidays {
        Some(path) => {
            // エラー文には、渡されたファイルの名前を出す（`holidays.csv` という決め打ちにしない）。
            let label = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| HOLIDAYS.to_string());
            read_holidays(path, &label)?
        }
        None => Vec::new(),
    };
    let holiday_map: BTreeMap<&str, Option<&str>> = holiday_rows
        .iter()
        .map(|(day, note)| (day.as_str(), note.as_deref()))
        .collect();

    // 範囲の外の休日は数えるだけ（行の数）。
    let first = first_day(from);
    let last = last_day(to);
    let holidays_outside = holiday_rows
        .iter()
        .filter(|(day, _)| day.as_str() < first.as_str() || day.as_str() > last.as_str())
        .count();

    let tx = conn.transaction()?;
    let mut days = 0usize;
    let mut business_days = 0usize;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO ops_calendar_days (day, month, is_business_day, note)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (day) DO UPDATE SET
               month = excluded.month,
               is_business_day = excluded.is_business_day,
               note = excluded.note",
        )?;
        for (year, month) in &months {
            let month_text = format!("{year:04}-{month:02}");
            for day in 1..=days_in_month(*year, *month) {
                let date = NaiveDate::from_ymd_opt(*year, *month, day)
                    .expect("月の形は検査済み（1 日から順に並べている）");
                let day_text = date.format("%Y-%m-%d").to_string();
                // 休日の行がある日は、曜日に関係なく 0 で note を入れる。
                let (is_business_day, note) = match holiday_map.get(day_text.as_str()) {
                    Some(note) => (0i64, note.map(str::to_string)),
                    None if is_weekend(date) => (0i64, None),
                    None => (1i64, None),
                };
                stmt.execute(params![day_text, month_text, is_business_day, note])?;
                days += 1;
                if is_business_day == 1 {
                    business_days += 1;
                }
            }
        }
    }
    tx.commit()?;

    Ok(CalendarSummary {
        days,
        business_days,
        holidays_outside,
    })
}

// ---------------------------------------------------------------------------
// 仮の 1 チーム（RL18）
// ---------------------------------------------------------------------------

/// 受け渡しの担当者の一覧から、仮の 1 チームの対応表（RL10 の `org-import` に渡せる CSV）を作る。
///
/// - DB は開かない。読むのは `hubspot_owners.csv`（見出し `owner_id,email,archived`）と、
///   あれば `zoom_phone_users.csv`（見出し `user_id,email,department`）。
/// - `from` は所属の始まり（`YYYY-MM-DD`）。`out_dir` は無いか空のディレクトリ。
/// - 書くのは `units.csv`・`members.csv`・`memberships.csv`・`identities.csv` の 4 つ。
///   目標（`targets.csv`）は作らない。
/// - メールは対応を作るのに使うだけで、ファイルにも DB にも書かない。エラー文にも出さない
///   （ファイル名・行番号・理由だけ）。
/// - 全員が `department = fs`・`role = player` なので、CS の割り振りの候補（RL05）は 1 人もいない。
pub fn provisional_org(
    owners_csv: &Path,
    zoom_users_csv: Option<&Path>,
    from: &str,
    out_dir: &Path,
) -> Result<ProvisionalSummary> {
    if !is_date(from) {
        bail!("--from の日付の形が違います（YYYY-MM-DD で指定してください）");
    }
    // 出力先は何か書く前に確かめる（何かあればエラーで、何も書かない）。
    check_out_dir(out_dir)?;

    let owners_label = file_label(owners_csv, HUBSPOT_OWNERS);
    let owners_table = read_csv(owners_csv, &owners_label, OWNERS_HEADER)?;
    let zoom_table = match zoom_users_csv {
        Some(path) => {
            let label = file_label(path, ZOOM_PHONE_USERS);
            let table = read_csv(path, &label, ZOOM_USERS_HEADER)?;
            Some((label, table))
        }
        None => None,
    };

    let mut owners: Vec<ProvisionalOwner> = Vec::with_capacity(owners_table.rows.len());
    for row in &owners_table.rows {
        let owner_id = row.text(&owners_label, 0)?;
        let archived = row.text(&owners_label, 2)?;
        // 同じ決まり（RL10）。ここで見つけないと、書いたファイルを org-import が弾く。
        if archived != "true" && archived != "false" {
            return Err(row_error(&owners_label, row.line, "bad_value"));
        }
        owners.push(ProvisionalOwner {
            owner_id: owner_id.to_string(),
            email: row.opt(1).map(str::to_string),
            archived: archived == "true",
        });
    }

    // 同じメールの担当者が 2 人以上いるときは、archived が false の人、それでも複数なら
    // owner_id の小さい人（数として比べる。`9` が `10` より前。数でないときは文字列の順）に結ぶ。
    // メールが空の担当者は結ばない。
    let mut by_email: BTreeMap<String, usize> = BTreeMap::new();
    for (index, owner) in owners.iter().enumerate() {
        let Some(email) = owner.email.as_deref() else {
            continue;
        };
        let key = normalize_email(email);
        match by_email.get(&key) {
            Some(current) if !owner.prefers_over(&owners[*current]) => {}
            _ => {
                by_email.insert(key, index);
            }
        }
    }

    let mut members: Vec<(String, String)> = Vec::new(); // (member_id, display_name)
    let mut identities: Vec<(String, String, String)> = Vec::new();
    for owner in &owners {
        let member_id = format!("hs-{}", owner.owner_id);
        members.push((member_id.clone(), format!("担当 {}", owner.owner_id)));
        identities.push((
            "hubspot_owner".to_string(),
            owner.owner_id.clone(),
            member_id,
        ));
    }

    let mut zoom_matched = 0usize;
    let mut zoom_only = 0usize;
    if let Some((label, table)) = &zoom_table {
        for row in &table.rows {
            let user_id = row.text(label, 0)?;
            // メールが空のユーザーは一致させない。
            let matched = row
                .opt(1)
                .map(normalize_email)
                .and_then(|key| by_email.get(&key).copied());
            let member_id = match matched {
                Some(index) => {
                    zoom_matched += 1;
                    format!("hs-{}", owners[index].owner_id)
                }
                None => {
                    zoom_only += 1;
                    let member_id = format!("zp-{user_id}");
                    members.push((member_id.clone(), format!("Zoom {user_id}")));
                    member_id
                }
            };
            identities.push((
                "zoom_phone_user".to_string(),
                user_id.to_string(),
                member_id,
            ));
        }
    }

    let summary = ProvisionalSummary {
        members: members.len(),
        zoom_matched,
        zoom_only,
    };

    // 全部の行を作ってから書く（途中で失敗したら、書いたファイルを消す）。
    let unit_id = "u-provisional";
    let units = vec![csv_line(&[unit_id, "仮のチーム", "fs", from, ""])];
    let member_lines: Vec<String> = members
        .iter()
        .map(|(member_id, display_name)| {
            // email は空（メールはファイルに書かない）。cohort・left_on も空。
            csv_line(&[member_id, display_name, "", "player", "fs", "", from, ""])
        })
        .collect();
    let membership_lines: Vec<String> = members
        .iter()
        .map(|(member_id, _)| csv_line(&[member_id, unit_id, from, ""]))
        .collect();
    let identity_lines: Vec<String> = identities
        .iter()
        .map(|(source, external_id, member_id)| csv_line(&[source, external_id, member_id]))
        .collect();

    let files: [(&str, &[&str], &[String]); 4] = [
        (UNITS, UNITS_HEADER, &units),
        (MEMBERS, MEMBERS_HEADER, &member_lines),
        (MEMBERSHIPS, MEMBERSHIPS_HEADER, &membership_lines),
        (IDENTITIES, IDENTITIES_HEADER, &identity_lines),
    ];
    write_provisional(out_dir, &files)?;

    Ok(summary)
}

/// 仮のチームの担当者の 1 行。
struct ProvisionalOwner {
    owner_id: String,
    email: Option<String>,
    archived: bool,
}

impl ProvisionalOwner {
    /// 同じメールの候補として、新しい方が優先か（archived が false の人、次に owner_id の小さい人）。
    ///
    /// `owner_id` は数として比べる（`9` が `10` より前）。数でないときは文字列の順。
    /// 数が同じ（`01` と `1` など）ときは、結果を毎回同じにするため文字列の順で決める。
    fn prefers_over(&self, other: &ProvisionalOwner) -> bool {
        if self.archived != other.archived {
            return !self.archived;
        }
        match (owner_number(&self.owner_id), owner_number(&other.owner_id)) {
            (Some(left), Some(right)) if left != right => left < right,
            _ => self.owner_id.as_str() < other.owner_id.as_str(),
        }
    }
}

/// `owner_id` を数として読む（数字だけ。`-1` や `1.5` は数でない）。読めなければ `None`。
fn owner_number(owner_id: &str) -> Option<u128> {
    if owner_id.is_empty() || !owner_id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    owner_id.parse().ok()
}

/// エラー文に出すファイル名（渡されたファイルの名前。取れなければ既定の名前）。
fn file_label(path: &Path, default: &str) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| default.to_string())
}

/// 出力先の検査。存在しないか、空のディレクトリなら良い。何かあればエラー。
fn check_out_dir(out_dir: &Path) -> Result<()> {
    if !out_dir.exists() {
        return Ok(());
    }
    if !out_dir.is_dir() {
        bail!("出力先がディレクトリではありません");
    }
    let mut entries = std::fs::read_dir(out_dir).map_err(|_| anyhow!("出力先を読めません"))?;
    if entries.next().is_some() {
        bail!("出力先が空ではありません（すでにあるファイルは上書きしません）");
    }
    Ok(())
}

/// 4 つの CSV を書く。途中で失敗したら、書いたファイルを消してエラーを返す。
///
/// CSV の 1 行は `summary_export::csv_line` を借りる（カンマ・引用符・改行を含む欄は引用符で囲む）。
fn write_provisional(out_dir: &Path, files: &[(&str, &[&str], &[String])]) -> Result<()> {
    std::fs::create_dir_all(out_dir)
        .map_err(|_| anyhow!("出力先のディレクトリを作成できません"))?;

    let mut written: Vec<std::path::PathBuf> = Vec::with_capacity(files.len());
    for (name, header, lines) in files {
        let mut body = String::new();
        body.push_str(&csv_line(header));
        body.push('\n');
        for line in *lines {
            body.push_str(line);
            body.push('\n');
        }
        let path = out_dir.join(name);
        if std::fs::write(&path, body.as_bytes()).is_err() {
            for path in &written {
                let _ = std::fs::remove_file(path);
            }
            bail!("出力先に書けません");
        }
        written.push(path);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 取り込みの中身
// ---------------------------------------------------------------------------

/// 取り込む CSV（必須 3 つと、任意 5 つ）。
struct Inputs<'a> {
    units: &'a Table,
    members: &'a Table,
    memberships: &'a Table,
    manual: Option<&'a Table>,
    exclusions: Option<&'a Table>,
    targets: Option<&'a Table>,
    owners: Option<&'a Table>,
    zoom_users: Option<&'a Table>,
}

/// 対応表の 1 行（`ops_member_identities` に入れる前の形）。
type IdentityKey = (String, String);

/// 目標の行の部門。人は、その月の初日のユニットの部門（無ければその人の部門）。
fn target_department(
    tx: &Transaction,
    month: &str,
    scope_type: &str,
    scope_id: &str,
) -> Result<String> {
    let sql = match scope_type {
        "member" => {
            "SELECT COALESCE(
               (SELECT u.department FROM ops_unit_memberships s
                  JOIN ops_units u ON u.unit_id = s.unit_id
                 WHERE s.member_id = p.member_id AND s.valid_from <= ?2 || '-01'
                   AND (s.valid_to IS NULL OR s.valid_to > ?2 || '-01')),
               p.department)
             FROM ops_members p WHERE p.member_id = ?1 AND ?2 <> ''"
        }
        "unit" => "SELECT department FROM ops_units WHERE unit_id = ?1 AND ?2 <> ''",
        _ => return Ok(scope_id.to_string()),
    };
    tx.query_row(sql, params![scope_id, month], |r| r.get(0))
        .map_err(|e| db_error(TARGETS, &e))
}

fn import_into(tx: &Transaction, inputs: &Inputs) -> Result<OrgImportSummary> {
    let mut summary = OrgImportSummary {
        units: inputs.units.rows.len(),
        members: inputs.members.rows.len(),
        memberships: inputs.memberships.rows.len(),
        identities_manual: inputs.manual.map(|table| table.rows.len()).unwrap_or(0),
        exclusions: inputs.exclusions.map(|table| table.rows.len()).unwrap_or(0),
        targets: inputs.targets.map(|table| table.rows.len()).unwrap_or(0),
        ..OrgImportSummary::default()
    };

    // 1. units.csv
    let mut file_units: BTreeSet<String> = BTreeSet::new();
    for row in &inputs.units.rows {
        let unit_id = row.text(UNITS, 0)?;
        let name = row.text(UNITS, 1)?;
        let department = row.text(UNITS, 2)?;
        check_one_of(UNITS, row, department, DEPARTMENTS)?;
        let active_from = row.text(UNITS, 3)?;
        check_date(UNITS, row, active_from)?;
        let active_to = row.optional_date(UNITS, 4)?;
        if !file_units.insert(unit_id.to_string()) {
            // レビュー指摘: 同じ unit_id が 2 回あると、黙って後の行で上書きになる。
            // 仕様書には扱いが無いので、targets.csv・exclusions.csv の重複と同じ `bad_value` にする。
            return Err(row_error(UNITS, row.line, "bad_value"));
        }
        tx.execute(
            "INSERT INTO ops_units (unit_id, name, department, active_from, active_to)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (unit_id) DO UPDATE SET
               name = excluded.name,
               department = excluded.department,
               active_from = excluded.active_from,
               active_to = excluded.active_to",
            params![unit_id, name, department, active_from, active_to],
        )
        .map_err(|e| db_error(UNITS, &e))?;
    }

    // 2. members.csv（email は DB に入れない。ファイルの中で重複したらエラー）
    let existing_members = member_ids(tx)?;
    let mut file_members: BTreeSet<String> = BTreeSet::new();
    let mut email_to_member: HashMap<String, String> = HashMap::new();
    for row in &inputs.members.rows {
        let member_id = row.text(MEMBERS, 0)?;
        let display_name = row.text(MEMBERS, 1)?;
        let role = row.text(MEMBERS, 3)?;
        check_one_of(MEMBERS, row, role, ROLES)?;
        let department = row.text(MEMBERS, 4)?;
        check_one_of(MEMBERS, row, department, DEPARTMENTS)?;
        let cohort = row.opt(5);
        let joined_on = row.optional_date(MEMBERS, 6)?;
        let left_on = row.optional_date(MEMBERS, 7)?;

        if let Some(email) = row.opt(2) {
            let key = normalize_email(email);
            if email_to_member.contains_key(&key) {
                return Err(row_error(MEMBERS, row.line, "duplicate_email"));
            }
            email_to_member.insert(key, member_id.to_string());
        }

        if !file_members.insert(member_id.to_string()) {
            // レビュー指摘: 同じ member_id が 2 回あると、黙って後の行で上書きになる（メールが無いとき）。
            // 仕様書には扱いが無いので、targets.csv・exclusions.csv の重複と同じ `bad_value` にする。
            // メールの重複（duplicate_email）は仕様書の規則なので、先にそちらを見る。
            return Err(row_error(MEMBERS, row.line, "bad_value"));
        }

        tx.execute(
            "INSERT INTO ops_members
               (member_id, display_name, role, department, cohort, joined_on, left_on)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (member_id) DO UPDATE SET
               display_name = excluded.display_name,
               role = excluded.role,
               department = excluded.department,
               cohort = excluded.cohort,
               joined_on = excluded.joined_on,
               left_on = excluded.left_on",
            params![
                member_id,
                display_name,
                role,
                department,
                cohort,
                joined_on,
                left_on
            ],
        )
        .map_err(|e| db_error(MEMBERS, &e))?;
    }
    summary.members_not_in_file = existing_members
        .iter()
        .filter(|member_id| !file_members.contains(*member_id))
        .count();

    // 3. memberships.csv（全部消してから入れ直す）
    tx.execute("DELETE FROM ops_unit_memberships", [])
        .map_err(|e| db_error(MEMBERSHIPS, &e))?;
    for row in &inputs.memberships.rows {
        let member_id = row.text(MEMBERSHIPS, 0)?;
        let unit_id = row.text(MEMBERSHIPS, 1)?;
        let valid_from = row.text(MEMBERSHIPS, 2)?;
        check_date(MEMBERSHIPS, row, valid_from)?;
        let valid_to = row.optional_date(MEMBERSHIPS, 3)?;
        if let Some(valid_to) = valid_to {
            // 表の制約（valid_to > valid_from）と同じ。先に確かめて、理由コードをそろえる。
            if valid_to <= valid_from {
                return Err(row_error(MEMBERSHIPS, row.line, "bad_value"));
            }
        }
        if !member_exists(tx, member_id)? {
            return Err(row_error(MEMBERSHIPS, row.line, "unknown_member"));
        }
        if !unit_exists(tx, unit_id)? {
            return Err(row_error(MEMBERSHIPS, row.line, "unknown_unit"));
        }
        // 期間の重なりは DB のトリガーが止める（同じ行が 2 回あるときも重なりになる）。
        tx.execute(
            "INSERT INTO ops_unit_memberships (member_id, unit_id, valid_from, valid_to)
             VALUES (?1, ?2, ?3, ?4)",
            params![member_id, unit_id, valid_from, valid_to],
        )
        .map_err(|e| {
            if is_constraint(&e) {
                row_error(MEMBERSHIPS, row.line, "overlap")
            } else {
                db_error(MEMBERSHIPS, &e)
            }
        })?;
    }

    // 4. 対応表をメモリで組み立てる
    let mut identities: BTreeMap<IdentityKey, String> = BTreeMap::new();
    let mut email_keys: BTreeSet<IdentityKey> = BTreeSet::new();
    let mut manual_keys: BTreeSet<IdentityKey> = BTreeSet::new();

    // 4-1. メールで結ぶ（HubSpot の担当）
    if let Some(owners) = inputs.owners {
        for row in &owners.rows {
            let owner_id = row.text(HUBSPOT_OWNERS, 0)?;
            let archived = row.text(HUBSPOT_OWNERS, 2)?;
            if archived != "true" && archived != "false" {
                return Err(row_error(HUBSPOT_OWNERS, row.line, "bad_value"));
            }
            let Some(email) = row.opt(1) else { continue };
            let Some(member_id) = email_to_member.get(&normalize_email(email)) else {
                continue;
            };
            let key = ("hubspot_owner".to_string(), owner_id.to_string());
            link_by_email(
                &mut identities,
                &mut email_keys,
                HUBSPOT_OWNERS,
                row,
                key,
                member_id,
            )?;
        }
    }

    // 4-2. メールで結ぶ（Zoom Phone のユーザー）
    if let Some(zoom_users) = inputs.zoom_users {
        for row in &zoom_users.rows {
            let user_id = row.text(ZOOM_PHONE_USERS, 0)?;
            let Some(email) = row.opt(1) else { continue };
            let Some(member_id) = email_to_member.get(&normalize_email(email)) else {
                continue;
            };
            let key = ("zoom_phone_user".to_string(), user_id.to_string());
            link_by_email(
                &mut identities,
                &mut email_keys,
                ZOOM_PHONE_USERS,
                row,
                key,
                member_id,
            )?;
        }
    }

    // 4-3. 手で結ぶ行
    if let Some(manual) = inputs.manual {
        for row in &manual.rows {
            let source = row.text(IDENTITIES, 0)?;
            check_one_of(IDENTITIES, row, source, IDENTITY_SOURCES)?;
            let external_id = row.text(IDENTITIES, 1)?;
            let member_id = row.text(IDENTITIES, 2)?;
            if !member_exists(tx, member_id)? {
                return Err(row_error(IDENTITIES, row.line, "unknown_member"));
            }
            let key = (source.to_string(), external_id.to_string());
            match identities.get(&key) {
                // メール（か前の行）で別の人に結ばれている。
                Some(existing) if existing != member_id => {
                    return Err(row_error(IDENTITIES, row.line, "identity_conflict"));
                }
                // 同じ人なら 1 行にまとめる。
                _ => {
                    identities.insert(key.clone(), member_id.to_string());
                }
            }
            manual_keys.insert(key);
        }
    }

    // 4-4. 除外（対応表にあるものはエラー）
    let mut exclusion_keys: BTreeSet<IdentityKey> = BTreeSet::new();
    let mut exclusion_rows: Vec<(IdentityKey, String)> = Vec::new();
    if let Some(exclusions) = inputs.exclusions {
        for row in &exclusions.rows {
            let source = row.text(EXCLUSIONS, 0)?;
            check_one_of(EXCLUSIONS, row, source, EXCLUSION_SOURCES)?;
            let external_id = row.text(EXCLUSIONS, 1)?;
            let reason = row.text(EXCLUSIONS, 2)?;
            check_one_of(EXCLUSIONS, row, reason, EXCLUSION_REASONS)?;
            let key = (source.to_string(), external_id.to_string());
            if identities.contains_key(&key) {
                return Err(row_error(EXCLUSIONS, row.line, "excluded_identity"));
            }
            if !exclusion_keys.insert(key.clone()) {
                // 質問: 同じ (source, external_id) が 2 回あるときの理由コードは仕様書に無い。
                // 表の主キーなので入れられない。いちばん近い `bad_value` にした。
                return Err(row_error(EXCLUSIONS, row.line, "bad_value"));
            }
            exclusion_rows.push((key, reason.to_string()));
        }
    }

    // 5. 対応表と除外を入れ直す
    tx.execute("DELETE FROM ops_member_identities", [])
        .map_err(|e| db_error(IDENTITIES, &e))?;
    for ((source, external_id), member_id) in &identities {
        tx.execute(
            "INSERT INTO ops_member_identities (source, external_id, member_id)
             VALUES (?1, ?2, ?3)",
            params![source, external_id, member_id],
        )
        .map_err(|e| db_error(IDENTITIES, &e))?;
    }
    tx.execute("DELETE FROM ops_identity_exclusions", [])
        .map_err(|e| db_error(EXCLUSIONS, &e))?;
    for ((source, external_id), reason) in &exclusion_rows {
        tx.execute(
            "INSERT INTO ops_identity_exclusions (source, external_id, reason)
             VALUES (?1, ?2, ?3)",
            params![source, external_id, reason],
        )
        .map_err(|e| db_error(EXCLUSIONS, &e))?;
    }

    // 6. targets.csv（ファイルに出てくる月と部門の行だけ消してから入れる。ほかの月・ほかの部門は残す）
    if let Some(targets) = inputs.targets {
        let mut replaced: BTreeSet<(String, String)> = BTreeSet::new();
        let mut rows: Vec<(u64, String, String, String, String, i64)> = Vec::new();
        for row in &targets.rows {
            let month = row.text(TARGETS, 0)?;
            if parse_month(month).is_none() {
                return Err(row_error(TARGETS, row.line, "bad_value"));
            }
            let scope_type = row.text(TARGETS, 1)?;
            check_one_of(TARGETS, row, scope_type, SCOPE_TYPES)?;
            let scope_id = row.text(TARGETS, 2)?;
            let metric = row.text(TARGETS, 3)?;
            let target_value = parse_target_value(row.text(TARGETS, 4)?)
                .ok_or_else(|| row_error(TARGETS, row.line, "bad_value"))?;

            match scope_type {
                "member" => {
                    if !member_exists(tx, scope_id)? {
                        return Err(row_error(TARGETS, row.line, "unknown_member"));
                    }
                }
                "unit" => {
                    if !unit_exists(tx, scope_id)? {
                        return Err(row_error(TARGETS, row.line, "unknown_unit"));
                    }
                }
                _ => {
                    // department は fs / bpo / cs のどれか。
                    if !DEPARTMENTS.contains(&scope_id) {
                        return Err(row_error(TARGETS, row.line, "bad_value"));
                    }
                }
            }
            if !metric_exists(tx, metric)? {
                return Err(row_error(TARGETS, row.line, "unknown_metric"));
            }

            replaced.insert((
                month.to_string(),
                target_department(tx, month, scope_type, scope_id)?,
            ));
            rows.push((
                row.line,
                month.to_string(),
                scope_type.to_string(),
                scope_id.to_string(),
                metric.to_string(),
                target_value,
            ));
        }
        for month in replaced.iter().map(|(m, _)| m).collect::<BTreeSet<_>>() {
            let mut stmt = tx
                .prepare(
                    "SELECT DISTINCT scope_type, scope_id FROM ops_monthly_targets WHERE month = ?1",
                )
                .map_err(|e| db_error(TARGETS, &e))?;
            let existing: Vec<(String, String)> = stmt
                .query_map(params![month], |r| Ok((r.get(0)?, r.get(1)?)))
                .and_then(|rows| rows.collect())
                .map_err(|e| db_error(TARGETS, &e))?;
            for (scope_type, scope_id) in existing {
                let department = target_department(tx, month, &scope_type, &scope_id)?;
                if replaced.contains(&(month.clone(), department)) {
                    tx.execute(
                        "DELETE FROM ops_monthly_targets
                          WHERE month = ?1 AND scope_type = ?2 AND scope_id = ?3",
                        params![month, scope_type, scope_id],
                    )
                    .map_err(|e| db_error(TARGETS, &e))?;
                }
            }
        }
        for (line, month, scope_type, scope_id, metric, target_value) in &rows {
            tx.execute(
                "INSERT INTO ops_monthly_targets
                   (month, scope_type, scope_id, metric, target_value)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![month, scope_type, scope_id, metric, target_value],
            )
            .map_err(|e| {
                if is_constraint(&e) {
                    // 質問: 同じ月の同じ対象・同じ指標が 2 回あるときの理由コードは仕様書に無い。
                    // 表の主キーなので入れられない。いちばん近い `bad_value` にした。
                    row_error(TARGETS, *line, "bad_value")
                } else {
                    db_error(TARGETS, &e)
                }
            })?;
        }
    }

    // 件数（対応表に入れたもの）
    summary.identities_email = email_keys
        .iter()
        .filter(|key| !manual_keys.contains(*key))
        .count();
    let members_with = |source: &str| -> HashSet<String> {
        identities
            .iter()
            .filter(|((key_source, _), _)| key_source == source)
            .map(|(_, member_id)| member_id.clone())
            .collect()
    };
    let with_hubspot = members_with("hubspot_owner");
    let with_zoom = members_with("zoom_phone_user");
    summary.members_without_hubspot = file_members
        .iter()
        .filter(|member_id| !with_hubspot.contains(*member_id))
        .count();
    summary.members_without_zoom = file_members
        .iter()
        .filter(|member_id| !with_zoom.contains(*member_id))
        .count();

    // 対応表にも除外にも無い担当・ユーザー（担当・ユーザーの数で数える）
    // 質問: 同じ ID が 2 回出てきたときの数え方は仕様書に無い。「担当・ユーザーの数」と書いてあるので、
    // 行の数ではなく ID の数で数える。
    let mut unmapped_owners: BTreeSet<String> = BTreeSet::new();
    if let Some(owners) = inputs.owners {
        for row in &owners.rows {
            if row.opt(2) != Some("false") {
                continue;
            }
            let owner_id = row.text(HUBSPOT_OWNERS, 0)?;
            let key = ("hubspot_owner".to_string(), owner_id.to_string());
            if !identities.contains_key(&key) && !exclusion_keys.contains(&key) {
                unmapped_owners.insert(owner_id.to_string());
            }
        }
    }
    summary.owners_unmapped = unmapped_owners.len();

    let mut unmapped_users: BTreeSet<String> = BTreeSet::new();
    if let Some(zoom_users) = inputs.zoom_users {
        for row in &zoom_users.rows {
            let user_id = row.text(ZOOM_PHONE_USERS, 0)?;
            let key = ("zoom_phone_user".to_string(), user_id.to_string());
            if !identities.contains_key(&key) && !exclusion_keys.contains(&key) {
                unmapped_users.insert(user_id.to_string());
            }
        }
    }
    summary.zoom_users_unmapped = unmapped_users.len();

    Ok(summary)
}

/// メールの突き合わせで 1 行足す。同じ (source, external_id) が別の人に結ばれていたらエラー。
///
/// 質問: `hubspot_owners.csv`・`zoom_phone_users.csv` の中で同じ ID が 2 回出て、別の人に結ばれたときの
/// 理由コードは仕様書に無い（仕様書は「同じ (source, external_id) が 2 つの違う member に結ばれたら
/// `identity_conflict`」とだけ書いている）。同じ規則を当てて `identity_conflict` にした。
fn link_by_email(
    identities: &mut BTreeMap<IdentityKey, String>,
    email_keys: &mut BTreeSet<IdentityKey>,
    file: &str,
    row: &Row,
    key: IdentityKey,
    member_id: &str,
) -> Result<()> {
    match identities.get(&key) {
        Some(existing) if existing != member_id => {
            Err(row_error(file, row.line, "identity_conflict"))
        }
        Some(_) => Ok(()),
        None => {
            identities.insert(key.clone(), member_id.to_string());
            email_keys.insert(key);
            Ok(())
        }
    }
}

/// DB のメンバー ID の一覧。
fn member_ids(tx: &Transaction) -> Result<HashSet<String>> {
    let mut stmt = tx.prepare("SELECT member_id FROM ops_members")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut out = HashSet::new();
    for row in rows {
        out.insert(row?);
    }
    Ok(out)
}

fn member_exists(tx: &Transaction, member_id: &str) -> Result<bool> {
    exists(
        tx,
        "SELECT EXISTS (SELECT 1 FROM ops_members WHERE member_id = ?1)",
        member_id,
    )
}

fn unit_exists(tx: &Transaction, unit_id: &str) -> Result<bool> {
    exists(
        tx,
        "SELECT EXISTS (SELECT 1 FROM ops_units WHERE unit_id = ?1)",
        unit_id,
    )
}

fn metric_exists(tx: &Transaction, metric: &str) -> Result<bool> {
    exists(
        tx,
        "SELECT EXISTS (SELECT 1 FROM ops_metrics WHERE metric = ?1)",
        metric,
    )
}

fn exists(tx: &Transaction, sql: &str, key: &str) -> Result<bool> {
    Ok(tx.query_row(sql, params![key], |row| row.get::<_, bool>(0))?)
}

// ---------------------------------------------------------------------------
// 付け直しの中身
// ---------------------------------------------------------------------------

fn load_identities(tx: &Transaction) -> Result<HashMap<IdentityKey, String>> {
    let mut stmt =
        tx.prepare("SELECT source, external_id, member_id FROM ops_member_identities")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (key, member_id) = row?;
        out.insert(key, member_id);
    }
    Ok(out)
}

/// `ops_deal_roles`: `external_owner_id` がある行の人を付け直す。
fn resolve_roles(
    tx: &Transaction,
    identities: &HashMap<IdentityKey, String>,
    summary: &mut ResolveSummary,
) -> Result<()> {
    let mut rows: Vec<(i64, String, String, Option<String>, String)> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT deal_id, role, valid_from_at, member_id, external_owner_id
               FROM ops_deal_roles
              WHERE external_owner_id IS NOT NULL",
        )?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }

    for (deal_id, role, valid_from_at, member_id, external_owner_id) in rows {
        let key = ("hubspot_owner".to_string(), external_owner_id);
        let new_member = identities.get(&key).cloned();
        if new_member == member_id {
            continue;
        }
        tx.execute(
            "UPDATE ops_deal_roles SET member_id = ?1
              WHERE deal_id = ?2 AND role = ?3 AND valid_from_at = ?4",
            params![new_member, deal_id, role, valid_from_at],
        )?;
        summary.roles += 1;
    }
    Ok(())
}

/// `ops_deals.owner_member_id`: 受理した raw の `$.data.owner_id` があるときだけ付け直す。
fn resolve_deals(
    tx: &Transaction,
    identities: &HashMap<IdentityKey, String>,
    summary: &mut ResolveSummary,
) -> Result<()> {
    let mut rows: Vec<(i64, String, Option<String>)> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT deal_id, hubspot_deal_id, owner_member_id
               FROM ops_deals
              WHERE hubspot_deal_id IS NOT NULL",
        )?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }

    for (deal_id, hubspot_deal_id, member_id) in rows {
        let payload: Option<String> = tx
            .query_row(
                "SELECT payload_json FROM ops_raw_records
                  WHERE source = 'hubspot' AND object_type = 'deal'
                    AND external_id = ?1 AND status = 'applied'",
                params![hubspot_deal_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(payload) = payload else { continue };
        let Some(owner_id) = payload_id(&payload, "owner_id") else {
            continue;
        };
        let new_member = member_of(identities, "hubspot_owner", owner_id);
        if new_member == member_id {
            continue;
        }
        tx.execute(
            "UPDATE ops_deals SET owner_member_id = ?1 WHERE deal_id = ?2",
            params![new_member, deal_id],
        )?;
        summary.deals += 1;
    }
    Ok(())
}

/// `ops_activities.member_id`: raw に担当・ユーザーのキーがあるときだけ付け直す。
///
/// 人が変わった活動の `ops_call_matches` は消す（Zoom 側・HubSpot 側のどちらでも）。
///
/// 取引（`resolve_deals`）は仕様書どおり raw の `status = 'applied'` を条件にするが、活動には
/// 「`raw_id` がある行」としか書いていないので、`raw_id` が指す raw をそのまま読む。
fn resolve_activities(
    tx: &Transaction,
    identities: &HashMap<IdentityKey, String>,
    summary: &mut ResolveSummary,
) -> Result<()> {
    let mut rows: Vec<(i64, String, Option<String>, i64)> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT activity_id, source, member_id, raw_id
               FROM ops_activities
              WHERE raw_id IS NOT NULL",
        )?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }

    for (activity_id, source, member_id, raw_id) in rows {
        let (payload_key, identity_source) = match source.as_str() {
            "hubspot" => ("owner_id", "hubspot_owner"),
            "zoom_phone" => ("user_id", "zoom_phone_user"),
            // ほかの source（zoom_meeting など）は付け直さない。
            _ => continue,
        };
        let payload: Option<String> = tx
            .query_row(
                "SELECT payload_json FROM ops_raw_records WHERE raw_id = ?1",
                params![raw_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(payload) = payload else { continue };
        let Some(external_id) = payload_id(&payload, payload_key) else {
            continue;
        };
        let new_member = member_of(identities, identity_source, external_id);
        if new_member == member_id {
            continue;
        }
        tx.execute(
            "UPDATE ops_activities SET member_id = ?1 WHERE activity_id = ?2",
            params![new_member, activity_id],
        )?;
        summary.activities += 1;
        let removed = tx.execute(
            "DELETE FROM ops_call_matches
              WHERE zoom_activity_id = ?1 OR hubspot_activity_id = ?1",
            params![activity_id],
        )?;
        summary.matches_removed += removed;
    }
    Ok(())
}

/// 対応表を引く（無ければ NULL）。
fn member_of(
    identities: &HashMap<IdentityKey, String>,
    source: &str,
    external_id: Option<String>,
) -> Option<String> {
    let external_id = external_id?;
    identities.get(&(source.to_string(), external_id)).cloned()
}

// ---------------------------------------------------------------------------
// CSV
// ---------------------------------------------------------------------------

/// CSV の 1 行（見出しの次の行から）。`line` は見出しを 1 行目とした行番号。
struct Row {
    line: u64,
    /// 前後の空白を外した欄。空の欄は `None`。
    cells: Vec<Option<String>>,
}

impl Row {
    /// 必須の欄。空なら `bad_value`。
    fn text(&self, file: &str, index: usize) -> Result<&str> {
        self.cells
            .get(index)
            .and_then(|cell| cell.as_deref())
            .ok_or_else(|| row_error(file, self.line, "bad_value"))
    }

    /// 任意の欄。空なら `None`。
    fn opt(&self, index: usize) -> Option<&str> {
        self.cells.get(index).and_then(|cell| cell.as_deref())
    }

    /// 任意の日付の欄。空なら `None`、形が違えば `bad_value`。
    fn optional_date(&self, file: &str, index: usize) -> Result<Option<&str>> {
        match self.opt(index) {
            None => Ok(None),
            Some(text) => {
                check_date(file, self, text)?;
                Ok(Some(text))
            }
        }
    }
}

/// 1 つの CSV ファイル。
struct Table {
    rows: Vec<Row>,
}

/// ディレクトリの CSV を読む。`required` が false でファイルが無ければ `None`。
fn read_table(dir: &Path, file: &str, header: &[&str], required: bool) -> Result<Option<Table>> {
    let path = dir.join(file);
    if !path.exists() {
        if required {
            return Err(file_error(file, "missing_file"));
        }
        return Ok(None);
    }
    read_csv(&path, file, header).map(Some)
}

/// 必須の CSV を読む。
fn read_required(dir: &Path, file: &str, header: &[&str]) -> Result<Table> {
    read_csv(&dir.join(file), file, header)
}

/// CSV を 1 つ読む。`file` はエラー文に出すファイル名。
///
/// - 文字コードは UTF-8。先頭の BOM は外す。
/// - 1 行目は見出し。列名と順が `header` と違えば `bad_header`。
/// - 欄の前後の空白は外し、空の欄は `None`。
fn read_csv(path: &Path, file: &str, header: &[&str]) -> Result<Table> {
    let bytes = std::fs::read(path).map_err(|_| file_error(file, "missing_file"))?;
    let text = String::from_utf8(bytes).map_err(|_| file_error(file, "bad_value"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text.as_str());

    // 欄の数が違う行は自分で確かめる（空行を読み飛ばすため）。
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_reader(text.as_bytes());

    let headers = reader
        .headers()
        .map_err(|_| row_error(file, 1, "bad_header"))?;
    let actual: Vec<&str> = headers.iter().map(str::trim).collect();
    if actual.as_slice() != header {
        return Err(row_error(file, 1, "bad_header"));
    }

    let mut rows = Vec::new();
    let mut record = csv::StringRecord::new();
    loop {
        match reader.read_record(&mut record) {
            Ok(false) => break,
            Ok(true) => {
                let Some(position) = record.position() else {
                    return Err(file_error(file, "bad_value"));
                };
                let line = line_of(text, position.byte());
                // 欄が 1 つ以下で空の行（空白だけの行）は読み飛ばす。
                if record.len() <= 1 && record.iter().all(|cell| cell.trim().is_empty()) {
                    continue;
                }
                if record.len() != header.len() {
                    return Err(row_error(file, line, "bad_value"));
                }
                let cells = record
                    .iter()
                    .map(|cell| {
                        let cell = cell.trim();
                        if cell.is_empty() {
                            None
                        } else {
                            Some(cell.to_string())
                        }
                    })
                    .collect();
                rows.push(Row { line, cells });
            }
            Err(e) => {
                let Some(position) = e.position() else {
                    return Err(file_error(file, "bad_value"));
                };
                let line = line_of(text, position.byte());
                return Err(row_error(file, line, "bad_value"));
            }
        }
    }
    Ok(Table { rows })
}

/// レコードの開始位置（バイト位置）から、行番号（1 から）を数える。
///
/// `csv` クレートは空行を読み飛ばし、位置を「そのレコードを探し始めた所」で返すので、
/// 前の行が空行だと実際の行より小さくなる。空行を飛ばした位置から数え直す。
fn line_of(text: &str, byte: u64) -> u64 {
    let bytes = text.as_bytes();
    let mut start = usize::try_from(byte)
        .unwrap_or(bytes.len())
        .min(bytes.len());
    while start < bytes.len() {
        if bytes[start] == b'\n' {
            start += 1;
        } else if bytes[start..].starts_with(b"\r\n") {
            start += 2;
        } else {
            break;
        }
    }
    1 + bytes[..start].iter().filter(|byte| **byte == b'\n').count() as u64
}

/// 休日の CSV（列 `day,note`）を読む。行の並びのまま返す（`note` が空なら `None`）。
///
/// `file` はエラー文に出す名前。`--holidays` で渡された名前を使う（`holidays.csv` 以外の名前を
/// 渡したときに、エラー文が渡した名前と食い違わないように）。
fn read_holidays(path: &Path, file: &str) -> Result<Vec<(String, Option<String>)>> {
    let table = read_csv(path, file, HOLIDAYS_HEADER)?;
    let mut out = Vec::new();
    for row in &table.rows {
        let day = row.text(file, 0)?;
        check_date(file, row, day)?;
        out.push((day.to_string(), row.opt(1).map(str::to_string)));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// メールの突き合わせ用の形（前後の空白を外し、ASCII を小文字にする）。
fn normalize_email(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// `YYYY-MM-DD` の形と実在の日付だけを受け付ける。
fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return false;
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

/// `YYYY-MM` の形と実在の月だけを受け付ける。
fn parse_month(text: &str) -> Option<(i32, u32)> {
    let bytes = text.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return None;
    }
    if ![0, 1, 2, 3, 5, 6]
        .iter()
        .all(|index| bytes[*index].is_ascii_digit())
    {
        return None;
    }
    let year: i32 = text.get(..4)?.parse().ok()?;
    let month: u32 = text.get(5..)?.parse().ok()?;
    NaiveDate::from_ymd_opt(year, month, 1)?;
    Some((year, month))
}

/// `from` から `to` までの月（両端を含む）。`MAX_MONTHS` を超えたらそこで止める。
fn month_span(from: (i32, u32), to: (i32, u32)) -> Vec<(i32, u32)> {
    let mut out = Vec::new();
    let (mut year, mut month) = from;
    while (year, month) <= to && out.len() <= MAX_MONTHS {
        out.push((year, month));
        if month == 12 {
            year += 1;
            month = 1;
        } else {
            month += 1;
        }
    }
    out
}

/// その月の日数。
fn days_in_month(year: i32, month: u32) -> u32 {
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("月の形は検査済み");
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    }
    .expect("月の形は検査済み");
    (next - first).num_days() as u32
}

fn first_day(month: (i32, u32)) -> String {
    format!("{:04}-{:02}-01", month.0, month.1)
}

fn last_day(month: (i32, u32)) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        month.0,
        month.1,
        days_in_month(month.0, month.1)
    )
}

/// 土日か。
fn is_weekend(date: NaiveDate) -> bool {
    matches!(date.weekday(), Weekday::Sat | Weekday::Sun)
}

/// 0 以上の整数だけを受け付ける（数字だけ。`+5` や `-0` は受け付けない）。
fn parse_target_value(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// raw の `payload_json` の `data` の中の `key` を読む。
///
/// - キーが無い・`data` が無い・JSON として読めない: `None`（付け直さない）
/// - 値が null: `Some(None)`（人を空にする）
/// - 値が文字列: `Some(Some(値))`
/// - 値がそれ以外（数値・真偽・配列・オブジェクト）: `None`
///
/// 質問: 仕様書は「文字列なら対応、null なら NULL」とだけ書いている。RL03 は文字列・null 以外の
/// 値を弾くので、受理した raw には現れない。現れたときに消すと事故につながるので、付け直さない。
fn payload_id(payload_json: &str, key: &str) -> Option<Option<String>> {
    let value: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let data = value.get("data")?.as_object()?;
    match data.get(key)? {
        serde_json::Value::Null => Some(None),
        serde_json::Value::String(text) => Some(Some(text.clone())),
        _ => None,
    }
}

/// 値が決まった候補のどれか。
fn check_one_of(file: &str, row: &Row, value: &str, allowed: &[&str]) -> Result<()> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(row_error(file, row.line, "bad_value"))
    }
}

/// 日付の形。
fn check_date(file: &str, row: &Row, text: &str) -> Result<()> {
    if is_date(text) {
        Ok(())
    } else {
        Err(row_error(file, row.line, "bad_value"))
    }
}

// ---------------------------------------------------------------------------
// エラー
// ---------------------------------------------------------------------------

/// 行のエラー（`members.csv 4 行目: duplicate_email`）。セルの値は出さない。
fn row_error(file: &str, line: u64, code: &str) -> anyhow::Error {
    anyhow!("{file} {line} 行目: {code}")
}

/// ファイルのエラー（`memberships.csv: missing_file`）。
fn file_error(file: &str, code: &str) -> anyhow::Error {
    anyhow!("{file}: {code}")
}

/// DB のエラー（SQL の本文や SQLite のメッセージは出さない）。
fn db_error(file: &str, e: &rusqlite::Error) -> anyhow::Error {
    anyhow!("{file}: DB に書き込めません（{}）", db::sqlite_reason(e))
}

fn is_constraint(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_email_trims_and_lowercases_ascii() {
        assert_eq!(
            normalize_email("  Sample-K@Example.INVALID "),
            "sample-k@example.invalid"
        );
        assert_eq!(
            normalize_email("サンプル@example.invalid"),
            "サンプル@example.invalid"
        );
    }

    #[test]
    fn is_date_accepts_only_real_dates() {
        assert!(is_date("2026-04-01"));
        assert!(!is_date("2026-4-1"));
        assert!(!is_date("2026-02-30"));
        assert!(!is_date("2026-13-01"));
        assert!(!is_date("2026/04/01"));
        assert!(!is_date("20260401"));
        assert!(!is_date(""));
    }

    #[test]
    fn parse_month_accepts_only_real_months() {
        assert_eq!(parse_month("2027-01"), Some((2027, 1)));
        assert_eq!(parse_month("2027-12"), Some((2027, 12)));
        assert_eq!(parse_month("2027-13"), None);
        assert_eq!(parse_month("2027-00"), None);
        assert_eq!(parse_month("2027-1"), None);
        assert_eq!(parse_month("202701"), None);
    }

    #[test]
    fn month_span_counts_both_ends() {
        assert_eq!(month_span((2027, 1), (2027, 2)), vec![(2027, 1), (2027, 2)]);
        assert_eq!(
            month_span((2026, 12), (2027, 1)),
            vec![(2026, 12), (2027, 1)]
        );
        // 25 か月（2027-01〜2029-01）は上限を超える。
        assert_eq!(month_span((2027, 1), (2029, 1)).len(), MAX_MONTHS + 1);
    }

    #[test]
    fn days_in_month_and_weekend() {
        assert_eq!(days_in_month(2027, 1), 31);
        assert_eq!(days_in_month(2027, 2), 28);
        assert_eq!(days_in_month(2028, 2), 29);
        assert!(is_weekend(NaiveDate::from_ymd_opt(2027, 1, 2).unwrap()));
        assert!(is_weekend(NaiveDate::from_ymd_opt(2027, 1, 3).unwrap()));
        assert!(!is_weekend(NaiveDate::from_ymd_opt(2027, 1, 4).unwrap()));
        assert_eq!(last_day((2027, 2)), "2027-02-28");
        assert_eq!(first_day((2027, 2)), "2027-02-01");
    }

    #[test]
    fn parse_target_value_accepts_zero_or_more_integers() {
        assert_eq!(parse_target_value("0"), Some(0));
        assert_eq!(parse_target_value("300"), Some(300));
        assert_eq!(parse_target_value("007"), Some(7));
        assert_eq!(parse_target_value("-1"), None);
        assert_eq!(parse_target_value("-0"), None);
        assert_eq!(parse_target_value("+5"), None);
        assert_eq!(parse_target_value("3.5"), None);
        assert_eq!(parse_target_value(""), None);
        assert_eq!(parse_target_value("多数"), None);
    }

    #[test]
    fn payload_id_reads_data_key() {
        assert_eq!(
            payload_id(r#"{"data":{"owner_id":"hs-1"}}"#, "owner_id"),
            Some(Some("hs-1".to_string()))
        );
        assert_eq!(
            payload_id(r#"{"data":{"owner_id":null}}"#, "owner_id"),
            Some(None)
        );
        assert_eq!(payload_id(r#"{"data":{}}"#, "owner_id"), None);
        assert_eq!(
            payload_id(r#"{"data":{"user_id":"zu-1"}}"#, "owner_id"),
            None
        );
        assert_eq!(payload_id(r#"{}"#, "owner_id"), None);
        assert_eq!(payload_id("not json", "owner_id"), None);
        assert_eq!(payload_id(r#"{"data":{"owner_id":5}}"#, "owner_id"), None);
    }

    #[test]
    fn line_of_counts_physical_lines() {
        // 見出し（1 行目）と 2 行目のあとに空行がある。
        let text = "a,b\n1,2\n\n3,4\n";
        assert_eq!(line_of(text, 0), 1);
        assert_eq!(line_of(text, 4), 2);
        // 空行から探し始めたレコードは、実際の行（4 行目）で数える。
        assert_eq!(line_of(text, 8), 4);
        // CRLF の空行も飛ばす。
        let crlf = "a,b\r\n1,2\r\n\r\n3,4\r\n";
        assert_eq!(line_of(crlf, 11), 4);
        // 範囲の外（末尾の後ろ）は数え直さないだけで、落ちない。
        assert_eq!(line_of(text, 999), 5);
    }
}
