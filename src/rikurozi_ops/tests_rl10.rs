//! RL10 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る（`migrate` だけ当てる。`load_sample` は使わない）。
//! `now` は `2027-01-12T03:00:00Z` に固定する。

use super::{call_match, cli, db, ingest, org};
use rusqlite::types::Value;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-12T03:00:00Z";

/// サンプルの CSV（`src/rikurozi_ops/fixtures/org/`）。
const CSV_FILES: [&str; 9] = [
    "units.csv",
    "members.csv",
    "memberships.csv",
    "identities.csv",
    "exclusions.csv",
    "targets.csv",
    "hubspot_owners.csv",
    "zoom_phone_users.csv",
    "holidays.csv",
];

/// テスト 1 の CLI の出力。
const IMPORT_LINE: &str = "units=2 members=4 memberships=4 identities_email=6 identities_manual=2 \
exclusions=2 targets=3 members_not_in_file=0 members_without_hubspot=0 members_without_zoom=1 \
owners_unmapped=0 zoom_users_unmapped=0";

/// テスト 14 の `resolve-members` の 1 行目。
const RESOLVE_LINE: &str = "roles=1 deals=1 activities=2 matches_removed=0";

/// テスト 15 の `resolve-members` の 1 行目。
const REMAPPED_LINE: &str = "roles=1 deals=1 activities=1 matches_removed=1";

/// テスト 17 の `calendar-fill` の出力。
const CALENDAR_LINE: &str = "days=59 business_days=38 holidays_outside=0";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rikurozi_ops/fixtures/org")
}

fn fixture(name: &str) -> PathBuf {
    fixture_dir().join(name)
}

/// `migrate` だけ当てた DB。
fn migrated_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
    }
    path
}

/// サンプルの CSV を一時ディレクトリに写す。
fn copy_fixtures(dir: &tempfile::TempDir) -> PathBuf {
    let out = dir.path().join("org");
    std::fs::create_dir_all(&out).unwrap();
    for name in CSV_FILES {
        std::fs::copy(fixture(name), out.join(name)).unwrap();
    }
    out
}

fn import(path: &Path, dir: &Path) -> Result<org::OrgImportSummary, String> {
    let mut conn = db::open(path).unwrap();
    org::import_org(&mut conn, dir).map_err(|e| format!("{e:#}"))
}

fn resolve(path: &Path) -> Result<org::ResolveSummary, String> {
    let mut conn = db::open(path).unwrap();
    org::resolve_members(&mut conn).map_err(|e| format!("{e:#}"))
}

fn match_calls(path: &Path) -> call_match::MatchSummary {
    let mut conn = db::open(path).unwrap();
    call_match::match_calls(&mut conn, NOW).unwrap()
}

/// `import_org(fixtures/org)` → `ingest_file(rl10.jsonl)` まで済ませた DB。
fn ingested_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = migrated_db(dir);
    import(&path, &fixture_dir()).unwrap();
    let mut conn = db::open(&path).unwrap();
    let summary = ingest::ingest_file(&mut conn, &fixture("rl10.jsonl"), NOW).unwrap();
    assert_eq!(summary.applied, 5);
    path
}

/// `identities.csv` に 2 行足したサンプル（一時ディレクトリ）。
fn fixtures_with_identities(dir: &tempfile::TempDir, lines: [&str; 2]) -> PathBuf {
    let out = copy_fixtures(dir);
    for line in lines {
        append_line(&out, "identities.csv", line);
    }
    out
}

/// さらに `hs-905`・`zu-905` を `m-904` に結んで取り込み、`resolve_members` と `match_calls` まで済ませた DB。
fn mapped_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = ingested_db(dir);
    let org = fixtures_with_identities(
        dir,
        ["hubspot_owner,hs-905,m-904", "zoom_phone_user,zu-905,m-904"],
    );
    import(&path, &org).unwrap();
    assert_eq!(resolve(&path).unwrap().to_line(), RESOLVE_LINE);
    assert_eq!(match_calls(&path).matched, 1);
    path
}

/// さらに `hs-905` を `m-903` に結び直して取り込み、`resolve_members` と `match_calls` まで済ませた DB
/// （テスト 15 の終わりの状態）。
fn remapped_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = mapped_db(dir);
    let org = fixtures_with_identities(
        dir,
        ["hubspot_owner,hs-905,m-903", "zoom_phone_user,zu-905,m-904"],
    );
    import(&path, &org).unwrap();
    assert_eq!(resolve(&path).unwrap().to_line(), REMAPPED_LINE);
    assert_eq!(match_calls(&path).matched, 0);
    path
}

/// 結果を行ごとに文字列にして返す（NULL は空文字）。
fn rows_in(conn: &Connection, sql: &str) -> Vec<Vec<String>> {
    let mut stmt = conn.prepare(sql).unwrap();
    let column_count = stmt.column_count();
    let mut query = stmt.query(rusqlite::params![]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = query.next().unwrap() {
        let mut values = Vec::with_capacity(column_count);
        for i in 0..column_count {
            let value: Value = row.get(i).unwrap();
            values.push(match value {
                Value::Null => String::new(),
                Value::Integer(n) => n.to_string(),
                Value::Real(f) => f.to_string(),
                Value::Text(t) => t,
                Value::Blob(_) => "<blob>".to_string(),
            });
        }
        out.push(values);
    }
    out
}

fn rows(path: &Path, sql: &str) -> Vec<Vec<String>> {
    let conn = db::open(path).unwrap();
    rows_in(&conn, sql)
}

fn count(path: &Path, sql: &str) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn to_strings(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect()
}

/// 取り込んだ表の中身（比べる用）。
fn dump(path: &Path) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for sql in [
        "SELECT unit_id, name, department, active_from, COALESCE(active_to, '')
           FROM ops_units ORDER BY unit_id",
        "SELECT member_id, display_name, role, department, COALESCE(cohort, ''),
                COALESCE(joined_on, ''), COALESCE(left_on, '')
           FROM ops_members ORDER BY member_id",
        "SELECT member_id, unit_id, valid_from, COALESCE(valid_to, '')
           FROM ops_unit_memberships ORDER BY member_id, valid_from",
        "SELECT source, external_id, member_id
           FROM ops_member_identities ORDER BY source, external_id",
        "SELECT source, external_id, reason
           FROM ops_identity_exclusions ORDER BY source, external_id",
        "SELECT month, scope_type, scope_id, metric, target_value
           FROM ops_monthly_targets ORDER BY month, scope_type, scope_id, metric",
    ] {
        out.extend(rows(path, sql));
    }
    out
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, NOW, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn replace_in(dir: &Path, name: &str, from: &str, to: &str) {
    let path = dir.join(name);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(from), "{name} に {from} が無い");
    std::fs::write(&path, text.replace(from, to)).unwrap();
}

fn append_line(dir: &Path, name: &str, line: &str) {
    let path = dir.join(name);
    let mut text = std::fs::read_to_string(&path).unwrap();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    text.push('\n');
    std::fs::write(&path, text).unwrap();
}

fn remove_lines_with(dir: &Path, name: &str, needle: &str) {
    let path = dir.join(name);
    let text = std::fs::read_to_string(&path).unwrap();
    let kept: Vec<&str> = text.lines().filter(|line| !line.contains(needle)).collect();
    assert!(
        kept.len() < text.lines().count(),
        "{name} に {needle} が無い"
    );
    std::fs::write(&path, kept.join("\n") + "\n").unwrap();
}

/// サンプルを写して 1 か所だけ変え、新しい DB に取り込んでエラー文を返す。
///
/// エラーのあと、DB に何も入っていないことも確かめる。
fn import_error_with(edit: impl FnOnce(&Path)) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);
    let org = copy_fixtures(&dir);
    edit(&org);
    let message = import(&path, &org).unwrap_err();
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_members"), 0);
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_member_identities"),
        0
    );
    message
}

// ---------------------------------------------------------------------
// 取り込み
// ---------------------------------------------------------------------

#[test]
fn import_writes_identities_exclusions_and_targets() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);

    let summary = import(&path, &fixture_dir()).unwrap();

    assert_eq!(summary.to_line(), IMPORT_LINE);
    assert_eq!(
        rows(
            &path,
            "SELECT source, external_id, member_id
               FROM ops_member_identities ORDER BY source, external_id"
        ),
        to_strings(&[
            vec!["hubspot_owner", "hs-901", "m-901"],
            vec!["hubspot_owner", "hs-901-old", "m-901"],
            vec!["hubspot_owner", "hs-902", "m-902"],
            vec!["hubspot_owner", "hs-903", "m-903"],
            vec!["hubspot_owner", "hs-904", "m-904"],
            vec!["zoom_phone_user", "zu-901", "m-901"],
            vec!["zoom_phone_user", "zu-903", "m-903"],
            vec!["zoom_phone_user", "zu-904-old", "m-904"],
        ])
    );
    assert_eq!(
        rows(
            &path,
            "SELECT source, external_id, reason
               FROM ops_identity_exclusions ORDER BY source, external_id"
        ),
        to_strings(&[
            vec!["hubspot_owner", "hs-pool-1", "pool"],
            vec!["zoom_phone_user", "zu-other-1", "other_department"],
        ])
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_monthly_targets"), 3);
    // メールは DB に保存しない（スキーマは変えない）。
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM pragma_table_info('ops_members') WHERE name = 'email'"
        ),
        0
    );
}

#[test]
fn import_twice_gives_the_same_result() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);

    let first = import(&path, &fixture_dir()).unwrap();
    let first_dump = dump(&path);
    let second = import(&path, &fixture_dir()).unwrap();

    assert_eq!(first.to_line(), IMPORT_LINE);
    assert_eq!(second, first);
    assert_eq!(dump(&path), first_dump);
}

#[test]
fn targets_are_replaced_for_the_months_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);
    import(&path, &fixture_dir()).unwrap();

    let org = copy_fixtures(&dir);
    std::fs::write(
        org.join("targets.csv"),
        "month,scope_type,scope_id,metric,target_value\n2027-01,member,m-901,connected_calls,320\n",
    )
    .unwrap();
    let summary = import(&path, &org).unwrap();

    assert_eq!(summary.targets, 1);
    assert_eq!(
        rows(
            &path,
            "SELECT month, scope_type, scope_id, metric, target_value
               FROM ops_monthly_targets ORDER BY month, scope_type, scope_id, metric"
        ),
        to_strings(&[vec!["2027-01", "member", "m-901", "connected_calls", "320"]])
    );
}

/// 部門ごとに置き換える。ファイルに無い部門の、同じ月の目標は残す。
#[test]
fn targets_of_departments_not_in_the_file_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);
    import(&path, &fixture_dir()).unwrap();
    let org = copy_fixtures(&dir);
    let write = |rows: &str| {
        std::fs::write(
            org.join("targets.csv"),
            format!("month,scope_type,scope_id,metric,target_value\n{rows}"),
        )
        .unwrap();
        import(&path, &org).unwrap();
    };
    write("2027-01,department,bpo,appointments,50\n");
    write("2027-01,department,fs,appointments,30\n");
    assert_eq!(
        rows(
            &path,
            "SELECT month, scope_type, scope_id, metric, target_value
               FROM ops_monthly_targets ORDER BY scope_type, scope_id, metric"
        ),
        to_strings(&[
            vec!["2027-01", "department", "bpo", "appointments", "50"],
            vec!["2027-01", "department", "fs", "appointments", "30"],
        ])
    );
}

#[test]
fn members_missing_from_the_file_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);
    import(&path, &fixture_dir()).unwrap();

    let org = copy_fixtures(&dir);
    remove_lines_with(&org, "members.csv", "m-904");
    remove_lines_with(&org, "identities.csv", "m-904");
    remove_lines_with(&org, "memberships.csv", "m-904");
    let summary = import(&path, &org).unwrap();

    assert_eq!(summary.members_not_in_file, 1);
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_members"), 4);
}

// ---------------------------------------------------------------------
// エラー
// ---------------------------------------------------------------------

#[test]
fn duplicate_email_in_members_is_rejected() {
    let message = import_error_with(|org| {
        replace_in(
            org,
            "members.csv",
            "sample-l@example.invalid",
            "SAMPLE-K@example.invalid",
        )
    });
    assert_eq!(message, "members.csv 3 行目: duplicate_email");
}

/// 同じ `member_id` が 2 回あると（メールが無くても）黙って上書きしない。
#[test]
fn duplicate_member_id_in_members_is_rejected() {
    let message = import_error_with(|org| {
        append_line(
            org,
            "members.csv",
            "m-904,サンプルZ,,manager,cs,,2026-06-01,",
        )
    });
    assert_eq!(message, "members.csv 6 行目: bad_value");
}

/// 同じ `member_id` かつ同じメールのときは、仕様書の規則（メールの重複）が先に出る。
#[test]
fn duplicate_member_id_with_the_same_email_is_duplicate_email() {
    let message = import_error_with(|org| {
        append_line(
            org,
            "members.csv",
            "m-901,サンプルK,sample-k@example.invalid,player,fs,2026,2026-04-01,",
        )
    });
    assert_eq!(message, "members.csv 6 行目: duplicate_email");
}

/// 同じ `unit_id` が 2 回あると黙って上書きしない。
#[test]
fn duplicate_unit_id_in_units_is_rejected() {
    let message = import_error_with(|org| {
        append_line(
            org,
            "units.csv",
            "u-fs-9,サンプルFS第9ユニット（改名）,fs,2026-04-01,",
        )
    });
    assert_eq!(message, "units.csv 4 行目: bad_value");
}

#[test]
fn excluded_identity_is_rejected() {
    let message =
        import_error_with(|org| append_line(org, "exclusions.csv", "hubspot_owner,hs-902,pool"));
    assert_eq!(message, "exclusions.csv 4 行目: excluded_identity");
}

#[test]
fn identity_conflict_is_rejected() {
    let message =
        import_error_with(|org| append_line(org, "identities.csv", "hubspot_owner,hs-901,m-902"));
    assert_eq!(message, "identities.csv 4 行目: identity_conflict");
}

#[test]
fn bad_header_is_rejected() {
    let message = import_error_with(|org| {
        replace_in(
            org,
            "units.csv",
            "unit_id,name,department,",
            "unit_id,name,dept,",
        )
    });
    assert_eq!(message, "units.csv 1 行目: bad_header");
}

#[test]
fn unknown_metric_is_rejected() {
    let message = import_error_with(|org| {
        replace_in(
            org,
            "targets.csv",
            "2027-01,member,m-901,connected_calls,300",
            "2027-01,member,m-901,xyz,300",
        )
    });
    assert_eq!(message, "targets.csv 2 行目: unknown_metric");
}

#[test]
fn overlapping_membership_is_rejected() {
    let message =
        import_error_with(|org| append_line(org, "memberships.csv", "m-901,u-bpo-9,2026-10-01,"));
    assert_eq!(message, "memberships.csv 6 行目: overlap");
}

#[test]
fn missing_file_is_rejected() {
    let message =
        import_error_with(|org| std::fs::remove_file(org.join("memberships.csv")).unwrap());
    assert_eq!(message, "memberships.csv: missing_file");
}

#[test]
fn error_messages_have_no_values() {
    let messages = [
        import_error_with(|org| {
            replace_in(
                org,
                "members.csv",
                "sample-l@example.invalid",
                "SAMPLE-K@example.invalid",
            )
        }),
        import_error_with(|org| {
            append_line(
                org,
                "members.csv",
                "m-904,サンプルZ,,manager,cs,,2026-06-01,",
            )
        }),
        import_error_with(|org| {
            append_line(
                org,
                "members.csv",
                "m-901,サンプルK,sample-k@example.invalid,player,fs,2026,2026-04-01,",
            )
        }),
        import_error_with(|org| {
            append_line(
                org,
                "units.csv",
                "u-fs-9,サンプルFS第9ユニット（改名）,fs,2026-04-01,",
            )
        }),
        import_error_with(|org| append_line(org, "exclusions.csv", "hubspot_owner,hs-902,pool")),
        import_error_with(|org| append_line(org, "identities.csv", "hubspot_owner,hs-901,m-902")),
        import_error_with(|org| {
            replace_in(
                org,
                "units.csv",
                "unit_id,name,department,",
                "unit_id,name,dept,",
            )
        }),
        import_error_with(|org| {
            replace_in(
                org,
                "targets.csv",
                "2027-01,member,m-901,connected_calls,300",
                "2027-01,member,m-901,xyz,300",
            )
        }),
        import_error_with(|org| append_line(org, "memberships.csv", "m-901,u-bpo-9,2026-10-01,")),
        import_error_with(|org| std::fs::remove_file(org.join("memberships.csv")).unwrap()),
    ];
    for message in messages {
        assert!(!message.contains("sample-"), "{message}");
        assert!(!message.contains("サンプル"), "{message}");
    }
}

// ---------------------------------------------------------------------
// 付け直し
// ---------------------------------------------------------------------

#[test]
fn ingested_rows_have_no_member_before_the_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);

    assert_eq!(
        rows(
            &path,
            "SELECT owner_member_id FROM ops_deals WHERE hubspot_deal_id = 'r10-d-1'"
        ),
        to_strings(&[vec![""]])
    );
    assert_eq!(
        rows(
            &path,
            "SELECT member_id FROM ops_deal_roles WHERE external_owner_id = 'hs-905'"
        ),
        to_strings(&[vec![""]])
    );
    assert_eq!(
        rows(
            &path,
            "SELECT source, member_id FROM ops_activities ORDER BY source"
        ),
        to_strings(&[vec!["hubspot", ""], vec!["zoom_phone", ""]])
    );
    assert_eq!(match_calls(&path).matched, 0);
}

#[test]
fn resolve_members_assigns_people_after_the_mapping_is_added() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);

    let org = fixtures_with_identities(
        &dir,
        ["hubspot_owner,hs-905,m-904", "zoom_phone_user,zu-905,m-904"],
    );
    import(&path, &org).unwrap();
    let summary = resolve(&path).unwrap();

    assert_eq!(summary.to_line(), RESOLVE_LINE);
    assert_eq!(
        rows(
            &path,
            "SELECT owner_member_id FROM ops_deals WHERE hubspot_deal_id = 'r10-d-1'"
        ),
        to_strings(&[vec!["m-904"]])
    );
    assert_eq!(
        rows(
            &path,
            "SELECT member_id FROM ops_deal_roles WHERE external_owner_id = 'hs-905'"
        ),
        to_strings(&[vec!["m-904"]])
    );
    assert_eq!(
        rows(
            &path,
            "SELECT source, member_id FROM ops_activities ORDER BY source"
        ),
        to_strings(&[vec!["hubspot", "m-904"], vec!["zoom_phone", "m-904"]])
    );
    assert_eq!(match_calls(&path).matched, 1);
}

#[test]
fn resolve_members_reassigns_and_removes_the_matches() {
    let dir = tempfile::tempdir().unwrap();
    let path = mapped_db(&dir);

    let org = fixtures_with_identities(
        &dir,
        ["hubspot_owner,hs-905,m-903", "zoom_phone_user,zu-905,m-904"],
    );
    import(&path, &org).unwrap();
    let summary = resolve(&path).unwrap();

    assert_eq!(summary.to_line(), REMAPPED_LINE);
    assert_eq!(
        rows(
            &path,
            "SELECT source, member_id FROM ops_activities ORDER BY source"
        ),
        to_strings(&[vec!["hubspot", "m-903"], vec!["zoom_phone", "m-904"]])
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_call_matches"), 0);
    // 人が違うので、照合し直しても付かない。
    assert_eq!(match_calls(&path).matched, 0);
}

/// テスト 15 の続き: 結び直しと照合の削除のあとにもう一度流しても、何も変わらない。
#[test]
fn resolve_members_twice_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = remapped_db(&dir);

    let summary = resolve(&path).unwrap();

    assert_eq!(
        summary.to_line(),
        "roles=0 deals=0 activities=0 matches_removed=0"
    );
}

// ---------------------------------------------------------------------
// 暦
// ---------------------------------------------------------------------

#[test]
fn calendar_fill_marks_weekends_and_holidays() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);
    let mut conn = db::open(&path).unwrap();

    let summary = org::fill_calendar(
        &mut conn,
        "2027-01",
        "2027-02",
        Some(&fixture("holidays.csv")),
    )
    .unwrap();

    assert_eq!(summary.to_line(), CALENDAR_LINE);
    assert_eq!(
        rows(
            &path,
            "SELECT is_business_day, note FROM ops_calendar_days WHERE day = '2027-01-11'"
        ),
        to_strings(&[vec!["0", "成人の日"]])
    );
    assert_eq!(
        rows(
            &path,
            "SELECT is_business_day, note FROM ops_calendar_days WHERE day = '2027-01-12'"
        ),
        to_strings(&[vec!["1", ""]])
    );
    assert_eq!(
        rows(
            &path,
            "SELECT is_business_day FROM ops_calendar_days WHERE day = '2027-02-11'"
        ),
        to_strings(&[vec!["0"]])
    );
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_calendar_days
              WHERE month = '2027-01' AND is_business_day = 1"
        ),
        19
    );
}

#[test]
fn calendar_fill_rejects_bad_ranges_and_is_repeatable() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);
    let mut conn = db::open(&path).unwrap();

    assert!(org::fill_calendar(&mut conn, "2027-03", "2027-01", None).is_err());
    // 25 か月（2027-01〜2029-01）。
    assert!(org::fill_calendar(&mut conn, "2027-01", "2029-01", None).is_err());

    let first = org::fill_calendar(
        &mut conn,
        "2027-01",
        "2027-02",
        Some(&fixture("holidays.csv")),
    )
    .unwrap();
    let second = org::fill_calendar(
        &mut conn,
        "2027-01",
        "2027-02",
        Some(&fixture("holidays.csv")),
    )
    .unwrap();

    assert_eq!(first.to_line(), CALENDAR_LINE);
    assert_eq!(second, first);
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_calendar_days"), 59);
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_org_import_prints_the_summary() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);

    let (code, out, err) = run_cli(&[
        "org-import",
        "--db",
        path.to_str().unwrap(),
        "--dir",
        fixture_dir().to_str().unwrap(),
    ]);

    assert_eq!(code, 0);
    assert_eq!(out, format!("{IMPORT_LINE}\n"));
    assert_eq!(err, "");
}

#[test]
fn cli_resolve_members_prints_two_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let org = fixtures_with_identities(
        &dir,
        ["hubspot_owner,hs-905,m-904", "zoom_phone_user,zu-905,m-904"],
    );

    let (code, _, _) = run_cli(&[
        "org-import",
        "--db",
        path.to_str().unwrap(),
        "--dir",
        org.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    let (code, out, err) = run_cli(&["resolve-members", "--db", path.to_str().unwrap()]);

    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "{RESOLVE_LINE}\n次に derive-events・match-calls・detect-batches を流してください\n"
        )
    );
    assert_eq!(err, "");
    assert_eq!(match_calls(&path).matched, 1);
}

#[test]
fn cli_calendar_fill_prints_the_summary() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);

    let (code, out, err) = run_cli(&[
        "calendar-fill",
        "--db",
        path.to_str().unwrap(),
        "--from",
        "2027-01",
        "--to",
        "2027-02",
        "--holidays",
        fixture("holidays.csv").to_str().unwrap(),
    ]);

    assert_eq!(code, 0);
    assert_eq!(out, format!("{CALENDAR_LINE}\n"));
    assert_eq!(err, "");
}

#[test]
fn cli_org_import_error_exits_with_1() {
    let dir = tempfile::tempdir().unwrap();
    let path = migrated_db(&dir);
    let org = copy_fixtures(&dir);
    replace_in(
        &org,
        "members.csv",
        "sample-l@example.invalid",
        "SAMPLE-K@example.invalid",
    );

    let (code, out, err) = run_cli(&[
        "org-import",
        "--db",
        path.to_str().unwrap(),
        "--dir",
        org.to_str().unwrap(),
    ]);

    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert_eq!(err, "members.csv 3 行目: duplicate_email\n");
}
