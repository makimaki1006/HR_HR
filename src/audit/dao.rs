//! 監査DB DAO レイヤ
//!
//! すべての関数は純粋な SQL 実行ラッパ。
//! エラーは tracing::warn に流しつつ戻り値は Result で返す。
//! 上位ハンドラは `let _ = ...` で無視することで本番影響を避ける設計。

use super::{new_uuid, now_iso8601, AuditDb};
use crate::db::turso_http::TursoDb;
use crate::handlers::helpers::{get_i64, get_str};
use serde::Serialize;
use ts_rs::TS;

// W8 (2026-09-29): 行の型は `/api/admin/*` `/api/my/*` の JSON にそのまま載るので
// `TS` を derive し、`app_api::tests::export_ts_bindings` から (依存型として) TS に書き出す。
// NULL の列は空文字 (`get_str`) で返る。i64 は `#[ts(type = "number")]` にする
// (ts-rs 既定の `bigint` は JSON.parse が返す number と合わず、React 側の比較が型エラーになる)。

/// accounts の 1 行。`disabled_at` が空でなければ無効化済み。
#[derive(Debug, Default, Clone, Serialize, TS)]
pub struct AccountRow {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub company: String,
    pub role: String,
    pub first_seen_at: String,
    pub last_login_at: String,
    #[ts(type = "number")]
    pub login_count: i64,
    pub disabled_at: String,
}

/// login_sessions の 1 行。`success` は 1 = 成功 / 0 = 失敗。失敗時は `account_id` が空で
/// `attempted_email` にメールが残る。
#[derive(Debug, Default, Clone, Serialize, TS)]
pub struct LoginSessionRow {
    pub id: String,
    pub account_id: String,
    pub attempted_email: String,
    pub started_at: String,
    pub ended_at: String,
    pub ip_hash: String,
    pub user_agent: String,
    pub login_method: String,
    #[ts(type = "number")]
    pub success: i64,
    pub failure_reason: String,
}

/// activity_logs の 1 行 (意味のある操作のみ記録)。
#[derive(Debug, Default, Clone, Serialize, TS)]
pub struct ActivityLogRow {
    pub id: String,
    pub account_id: String,
    pub session_id: String,
    pub at: String,
    pub event_type: String,
    pub target_type: String,
    pub target_id: String,
    pub meta: String,
}

// ============================================================================
// accounts
// ============================================================================

/// email をキーにアカウントを upsert し、`account_id` を返す。
///
/// - 未登録 → INSERT (role='user', login_count=1, first_seen/last_login=now)
/// - 登録済 → UPDATE last_login_at, login_count += 1
///
/// Returns: accounts.id (UUID)
pub fn upsert_account(
    audit: &AuditDb,
    email: &str,
    admin_emails: &[String],
) -> Result<String, String> {
    let turso = audit.turso();
    let now = now_iso8601();
    let role = if admin_emails.iter().any(|a| a.eq_ignore_ascii_case(email)) {
        "admin"
    } else {
        "user"
    };

    // 既存検索
    let rows = turso.query(
        "SELECT id, role FROM accounts WHERE email = ?1 LIMIT 1",
        &[&email],
    )?;

    if let Some(row) = rows.first() {
        let id = get_str(row, "id");
        let existing_role = get_str(row, "role");
        // 管理者昇格が必要なら role も更新
        if existing_role != role && role == "admin" {
            let _ = turso.execute(
                "UPDATE accounts SET role = ?1, last_login_at = ?2, login_count = login_count + 1 WHERE id = ?3",
                &[&role, &now, &id],
            );
        } else {
            let _ = turso.execute(
                "UPDATE accounts SET last_login_at = ?1, login_count = login_count + 1 WHERE id = ?2",
                &[&now, &id],
            );
        }
        return Ok(id);
    }

    // 新規登録
    let id = new_uuid();
    turso.execute(
        "INSERT INTO accounts (id, email, role, first_seen_at, last_login_at, login_count) \
         VALUES (?1, ?2, ?3, ?4, ?4, 1)",
        &[&id, &email, &role, &now],
    )?;
    tracing::info!(email = %email, role = %role, "account auto-provisioned");
    Ok(id)
}

/// `is_email_disabled` の SQL (テストで本物の SQLite に流すため定数にしている)
pub(crate) const IS_EMAIL_DISABLED_SQL: &str = "SELECT disabled_at FROM accounts \
     WHERE lower(email) = lower(?1) AND disabled_at IS NOT NULL AND disabled_at <> '' \
     LIMIT 1";

/// email のアカウントが無効化 (`disabled_at` に値あり) されているか。
///
/// ログイン時 (OIDC・パスワードとも) に呼ぶ。email は大文字小文字を区別せずに照合する
/// (パスワードログインでは入力どおりの表記で accounts に入っているため)。
/// 未登録なら `Ok(false)`。
pub fn is_email_disabled(turso: &TursoDb, email: &str) -> Result<bool, String> {
    let rows = turso.query(IS_EMAIL_DISABLED_SQL, &[&email])?;
    Ok(rows
        .first()
        .is_some_and(|r| !get_str(r, "disabled_at").trim().is_empty()))
}

/// `find_roles_by_email` の SQL (テストで本物の SQLite に流すため定数にしている)
pub(crate) const ROLES_BY_EMAIL_SQL: &str =
    "SELECT role FROM accounts WHERE lower(email) = lower(?1)";

/// email に対応する `accounts.role` の生の値の一覧 (大文字小文字を区別せず照合)。
///
/// CRM の役割判定 (`crm::rbac`) 用。行が無ければ空 Vec。**照会の失敗は `Err` で返す**
/// (呼び出し側が「読めなかった」と「行が無い」を区別し、読めないときに権限を広げないため)。
/// 同じメールの行が複数あっても全部返す (呼び出し側が最小権限を採る)。
pub fn find_roles_by_email(turso: &TursoDb, email: &str) -> Result<Vec<String>, String> {
    let rows = turso.query(ROLES_BY_EMAIL_SQL, &[&email])?;
    Ok(rows.iter().map(|r| get_str(r, "role")).collect())
}

/// 役割の変更 (管理者の操作でのみ呼ぶ)。対象の存在確認は呼び出し側 (`find_account_by_id`) で行う。
pub fn update_account_role(turso: &TursoDb, account_id: &str, role: &str) -> Result<(), String> {
    turso.execute(
        "UPDATE accounts SET role = ?1 WHERE id = ?2",
        &[&role, &account_id],
    )
}

/// 管理者の役割 (role = admin) なのに `admin_emails` に無い人の人数と、そのうち無効にした人の人数 (起動時のログ用。メールは返さない)
pub fn admins_not_listed(
    audit: &AuditDb,
    admin_emails: &[String],
) -> Result<(usize, usize), String> {
    let rows = audit.turso().query(
        "SELECT email, disabled_at FROM accounts WHERE role = 'admin'",
        &[],
    )?;
    let out: Vec<bool> = rows
        .iter()
        .filter(|r| {
            let e = get_str(r, "email");
            !admin_emails
                .iter()
                .any(|a| a.trim().eq_ignore_ascii_case(e.trim()))
        })
        .map(|r| !get_str(r, "disabled_at").is_empty())
        .collect();
    Ok((out.len(), out.iter().filter(|d| **d).count()))
}

/// アカウント全件取得 (管理者画面用、最大 limit 件)。
pub fn list_accounts(turso: &TursoDb, limit: i64) -> Vec<AccountRow> {
    let rows = turso
        .query(
            "SELECT id, email, display_name, company, role, first_seen_at, \
                    last_login_at, login_count, disabled_at \
             FROM accounts ORDER BY last_login_at DESC NULLS LAST LIMIT ?1",
            &[&limit],
        )
        .unwrap_or_default();
    rows.into_iter().map(row_to_account).collect()
}

/// email で 1 件取得
pub fn find_account_by_email(turso: &TursoDb, email: &str) -> Option<AccountRow> {
    let rows = turso
        .query(
            "SELECT id, email, display_name, company, role, first_seen_at, \
                    last_login_at, login_count, disabled_at \
             FROM accounts WHERE email = ?1 LIMIT 1",
            &[&email],
        )
        .ok()?;
    rows.into_iter().next().map(row_to_account)
}

/// id で 1 件取得
pub fn find_account_by_id(turso: &TursoDb, id: &str) -> Option<AccountRow> {
    let rows = turso
        .query(
            "SELECT id, email, display_name, company, role, first_seen_at, \
                    last_login_at, login_count, disabled_at \
             FROM accounts WHERE id = ?1 LIMIT 1",
            &[&id],
        )
        .ok()?;
    rows.into_iter().next().map(row_to_account)
}

/// プロフィール自己編集 (display_name / company のみ)
pub fn update_profile(
    turso: &TursoDb,
    account_id: &str,
    display_name: &str,
    company: &str,
) -> Result<(), String> {
    turso.execute(
        "UPDATE accounts SET display_name = ?1, company = ?2 WHERE id = ?3",
        &[&display_name, &company, &account_id],
    )
}

fn row_to_account(r: std::collections::HashMap<String, serde_json::Value>) -> AccountRow {
    AccountRow {
        id: get_str(&r, "id"),
        email: get_str(&r, "email"),
        display_name: get_str(&r, "display_name"),
        company: get_str(&r, "company"),
        role: get_str(&r, "role"),
        first_seen_at: get_str(&r, "first_seen_at"),
        last_login_at: get_str(&r, "last_login_at"),
        login_count: get_i64(&r, "login_count"),
        disabled_at: get_str(&r, "disabled_at"),
    }
}

// ============================================================================
// login_sessions
// ============================================================================

/// ログイン成功時: 新しい login_session を作成し、その session_id を返す
pub fn insert_login_session(
    audit: &AuditDb,
    account_id: &str,
    ip_hash: &str,
    user_agent: &str,
    login_method: &str,
) -> Result<String, String> {
    let id = new_uuid();
    let now = now_iso8601();
    audit.turso().execute(
        "INSERT INTO login_sessions \
         (id, account_id, started_at, ip_hash, user_agent, login_method, success) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
        &[&id, &account_id, &now, &ip_hash, &user_agent, &login_method],
    )?;
    Ok(id)
}

/// 認証 Cookie が示す成功ログインが、同じ本人・方法で未終了か確認する。
/// 照会失敗は呼び出し側で復元を拒否する (失効済み Cookie を通さない)。
pub(crate) fn active_login_account(
    turso: &TursoDb,
    session_id: &str,
    email: &str,
    method: &str,
) -> Result<Option<String>, String> {
    let rows = turso.query(
        "SELECT s.account_id FROM login_sessions s JOIN accounts a ON a.id = s.account_id \
         WHERE s.id = ?1 AND lower(a.email) = lower(?2) AND s.login_method = ?3 \
         AND s.success = 1 AND s.ended_at IS NULL",
        &[&session_id, &email, &method],
    )?;
    Ok(rows
        .first()
        .map(|r| get_str(r, "account_id"))
        .filter(|id| !id.is_empty()))
}

/// ログアウト時: ended_at を埋める
pub fn mark_session_ended(audit: &AuditDb, session_id: &str) -> Result<(), String> {
    let now = now_iso8601();
    audit.turso().execute(
        "UPDATE login_sessions SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL",
        &[&now, &session_id],
    )
}

/// ログイン失敗を記録 (account_id=NULL、attempted_email に生で残す)
pub fn log_failed_login(
    audit: &AuditDb,
    attempted_email: &str,
    ip_hash: &str,
    user_agent: &str,
    login_method: &str,
    failure_reason: &str,
) -> Result<(), String> {
    let id = new_uuid();
    let now = now_iso8601();
    audit.turso().execute(
        "INSERT INTO login_sessions \
         (id, attempted_email, started_at, ip_hash, user_agent, login_method, success, failure_reason) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
        &[&id, &attempted_email, &now, &ip_hash, &user_agent, &login_method, &failure_reason],
    )
}

/// 特定アカウントの最近の login_sessions (成功・失敗両方)
pub fn list_sessions_for_account(
    turso: &TursoDb,
    account_id: &str,
    limit: i64,
) -> Vec<LoginSessionRow> {
    turso
        .query(
            "SELECT id, account_id, attempted_email, started_at, ended_at, ip_hash, \
                    user_agent, login_method, success, failure_reason \
             FROM login_sessions WHERE account_id = ?1 ORDER BY started_at DESC LIMIT ?2",
            &[&account_id, &limit],
        )
        .unwrap_or_default()
        .into_iter()
        .map(row_to_session)
        .collect()
}

/// 失敗ログだけ抽出 (管理者監視画面用)
pub fn list_recent_failures(turso: &TursoDb, limit: i64) -> Vec<LoginSessionRow> {
    turso
        .query(
            "SELECT id, account_id, attempted_email, started_at, ended_at, ip_hash, \
                    user_agent, login_method, success, failure_reason \
             FROM login_sessions WHERE success = 0 ORDER BY started_at DESC LIMIT ?1",
            &[&limit],
        )
        .unwrap_or_default()
        .into_iter()
        .map(row_to_session)
        .collect()
}

fn row_to_session(r: std::collections::HashMap<String, serde_json::Value>) -> LoginSessionRow {
    LoginSessionRow {
        id: get_str(&r, "id"),
        account_id: get_str(&r, "account_id"),
        attempted_email: get_str(&r, "attempted_email"),
        started_at: get_str(&r, "started_at"),
        ended_at: get_str(&r, "ended_at"),
        ip_hash: get_str(&r, "ip_hash"),
        user_agent: get_str(&r, "user_agent"),
        login_method: get_str(&r, "login_method"),
        success: get_i64(&r, "success"),
        failure_reason: get_str(&r, "failure_reason"),
    }
}

// ============================================================================
// activity_logs
// ============================================================================

/// 重要操作を1件記録 (fire-and-forget。失敗しても本番動作に影響させない)。記録できたら true
pub fn insert_activity(
    audit: &AuditDb,
    account_id: &str,
    session_id: &str,
    event_type: &str,
    target_type: &str,
    target_id: &str,
    meta: &str,
) -> bool {
    let id = new_uuid();
    let at = now_iso8601();
    let result = audit.turso().execute(
        "INSERT INTO activity_logs \
         (id, account_id, session_id, at, event_type, target_type, target_id, meta) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        &[
            &id,
            &account_id,
            &session_id,
            &at,
            &event_type,
            &target_type,
            &target_id,
            &meta,
        ],
    );
    if let Err(e) = result {
        tracing::warn!(
            event = %event_type,
            account_id = %account_id,
            "activity log failed: {e}"
        );
        return false;
    }
    true
}

/// 特定アカウントの最近のアクティビティ
pub fn list_activity_for_account(
    turso: &TursoDb,
    account_id: &str,
    limit: i64,
) -> Vec<ActivityLogRow> {
    turso
        .query(
            "SELECT id, account_id, session_id, at, event_type, target_type, target_id, meta \
             FROM activity_logs WHERE account_id = ?1 ORDER BY at DESC LIMIT ?2",
            &[&account_id, &limit],
        )
        .unwrap_or_default()
        .into_iter()
        .map(row_to_activity)
        .collect()
}

/// 利用集計 1 行 (ユーザー × 機能)
///
/// 2026-08-10 追加: 管理者が「誰が・どの機能を・どれだけ使ったか」を
/// 追えるようにするための集計。個別ログではなく GROUP BY 済みの結果を返す。
#[derive(Debug, Default, Clone, Serialize)]
pub struct UsageRow {
    pub account_id: String,
    pub email: String,
    pub event_type: String,
    /// `view_tab` のときだけタブのパス (例: `/tab/survey`)。他のイベントでは空。
    ///
    /// 2026-08-10: 当初は event_type だけで GROUP BY していたため、タブ閲覧が
    /// 「タブを開く:」と行き先不明のまま 1 行に潰れ、「どのタブが使われているか」を
    /// 出すという目的を果たせていなかった。タブだけ target_id も集計キーに含める。
    /// 他イベントを一律に含めないのは、企業カルテ閲覧などが対象 ID ごとに
    /// 行数分だけ散らばって一覧が読めなくなるため。
    pub target_id: String,
    pub count: i64,
    pub last_at: String,
}

/// タブ閲覧のみ target_id を集計キーに含めるための SQL 断片
const USAGE_TARGET_KEY: &str =
    "CASE WHEN event_type = 'view_tab' THEN target_id ELSE '' END AS target_key";

/// 指定日時以降の「ユーザー × 機能」利用回数。多い順。
pub fn usage_by_account_and_event(turso: &TursoDb, since_iso: &str, limit: i64) -> Vec<UsageRow> {
    let sql = format!(
        "SELECT a.account_id AS account_id, \
                COALESCE(ac.email, '') AS email, \
                a.event_type AS event_type, \
                CASE WHEN a.event_type = 'view_tab' THEN a.target_id ELSE '' END AS target_key, \
                COUNT(*) AS cnt, \
                MAX(a.at) AS last_at \
         FROM activity_logs a \
         LEFT JOIN accounts ac ON ac.id = a.account_id \
         WHERE a.at >= ?1 \
         GROUP BY a.account_id, a.event_type, target_key \
         ORDER BY cnt DESC LIMIT ?2"
    );
    turso
        .query(&sql, &[&since_iso, &limit])
        .unwrap_or_default()
        .into_iter()
        .map(|r| UsageRow {
            account_id: get_str(&r, "account_id"),
            email: get_str(&r, "email"),
            event_type: get_str(&r, "event_type"),
            target_id: get_str(&r, "target_key"),
            count: get_i64(&r, "cnt"),
            last_at: get_str(&r, "last_at"),
        })
        .collect()
}

/// 指定日時以降の「機能ごと」利用回数（全ユーザー合算）。多い順。
pub fn usage_by_event(turso: &TursoDb, since_iso: &str, limit: i64) -> Vec<UsageRow> {
    let sql = format!(
        "SELECT '' AS account_id, '' AS email, \
                event_type AS event_type, {USAGE_TARGET_KEY}, \
                COUNT(*) AS cnt, MAX(at) AS last_at \
         FROM activity_logs WHERE at >= ?1 \
         GROUP BY event_type, target_key ORDER BY cnt DESC LIMIT ?2"
    );
    turso
        .query(&sql, &[&since_iso, &limit])
        .unwrap_or_default()
        .into_iter()
        .map(|r| UsageRow {
            account_id: String::new(),
            email: String::new(),
            event_type: get_str(&r, "event_type"),
            target_id: get_str(&r, "target_key"),
            count: get_i64(&r, "cnt"),
            last_at: get_str(&r, "last_at"),
        })
        .collect()
}

/// 指定日時以降の「ユーザーごと」総操作回数。多い順。
pub fn usage_by_account(turso: &TursoDb, since_iso: &str, limit: i64) -> Vec<UsageRow> {
    turso
        .query(
            "SELECT a.account_id AS account_id, \
                    COALESCE(ac.email, '') AS email, \
                    '' AS event_type, \
                    COUNT(*) AS cnt, \
                    MAX(a.at) AS last_at \
             FROM activity_logs a \
             LEFT JOIN accounts ac ON ac.id = a.account_id \
             WHERE a.at >= ?1 \
             GROUP BY a.account_id ORDER BY cnt DESC LIMIT ?2",
            &[&since_iso, &limit],
        )
        .unwrap_or_default()
        .into_iter()
        .map(|r| UsageRow {
            account_id: get_str(&r, "account_id"),
            email: get_str(&r, "email"),
            event_type: String::new(),
            target_id: String::new(),
            count: get_i64(&r, "cnt"),
            last_at: get_str(&r, "last_at"),
        })
        .collect()
}

/// 1年より古いログを削除 (日次バッチから呼ぶ)
pub fn purge_old_activity(audit: &AuditDb) -> Result<(), String> {
    let cutoff_at = chrono::Utc::now() - chrono::Duration::days(365);
    // activity / sessions are ISO8601, email measurements use milliseconds.
    let cutoff = cutoff_at.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    audit
        .turso()
        .execute("DELETE FROM activity_logs WHERE at < ?1", &[&cutoff])?;
    audit.turso().execute(
        "DELETE FROM login_sessions WHERE started_at < ?1",
        &[&cutoff],
    )?;
    let flags_cutoff = (chrono::Utc::now() - chrono::Duration::days(400))
        .format("%Y-%m-%d")
        .to_string();
    audit.turso().execute(
        "DELETE FROM consulting_deal_flags WHERE data_day < ?1",
        &[&flags_cutoff],
    )?;
    audit.turso().execute(
        "DELETE FROM call_talk_reviews WHERE call_at < ?1",
        &[&cutoff],
    )?;
    audit.turso().execute(
        "DELETE FROM call_contact_marks WHERE call_at < ?1",
        &[&cutoff],
    )?;
    audit.turso().execute(
        "DELETE FROM notice_dm_sends WHERE day < ?1 AND recipient <> '#switch'",
        &[&cutoff],
    )?;
    audit
        .turso()
        .execute("DELETE FROM flow_actions WHERE updated_at < ?1", &[&cutoff])?;
    audit.turso().execute(
        "DELETE FROM flow_practice_log WHERE started_at < ?1",
        &[&cutoff],
    )?;
    audit.turso().execute(
        "DELETE FROM deal_talk_shares WHERE saved_at < ?1",
        &[&cutoff],
    )?;
    audit.turso().execute(
        "DELETE FROM apo_judge_trials WHERE judged_at < ?1",
        &[&cutoff],
    )?;
    audit.turso().execute(
        "DELETE FROM apo_judge_quotes WHERE judged_at < ?1",
        &[&cutoff],
    )?;
    let preps_cutoff = (chrono::Utc::now() - chrono::Duration::days(90)).to_rfc3339();
    audit.turso().execute(
        "DELETE FROM flow_meeting_preps WHERE made_at < ?1",
        &[&preps_cutoff],
    )?;
    audit.turso().execute(
        "DELETE FROM flow_indeed_sets WHERE imported_at < ?1",
        &[&cutoff],
    )?;
    // 消えた調べものの「この取引に出さない」印も消す
    audit.turso().execute(
        "DELETE FROM flow_indeed_hidden WHERE set_key NOT IN (SELECT set_key FROM flow_indeed_sets)",
        &[],
    )?;
    audit.turso().execute(
        "DELETE FROM flow_indeed_links WHERE set_key NOT IN (SELECT set_key FROM flow_indeed_sets)",
        &[],
    )?;
    let assigned_cutoff = (chrono::Utc::now()
        - chrono::Duration::days(crate::flow::volume::KEEP_DAYS))
    .date_naive()
    .to_string();
    audit.turso().execute(
        "DELETE FROM flow_applicant_assignees WHERE day < ?1",
        &[&assigned_cutoff],
    )?;
    let marks_cutoff = (chrono::Utc::now()
        - chrono::Duration::days(crate::flow::worker::MARK_KEEP_DAYS))
    .to_rfc3339();
    audit.turso().execute(
        "DELETE FROM flow_task_marks WHERE marked_at < ?1",
        &[&marks_cutoff],
    )?;
    crate::crm::email::tracking::purge_old_tracking(audit.turso(), cutoff_at.timestamp_millis())?;
    tracing::info!(cutoff = %cutoff, "purged activity/sessions/email tracking older than 1 year");
    Ok(())
}

fn row_to_activity(r: std::collections::HashMap<String, serde_json::Value>) -> ActivityLogRow {
    ActivityLogRow {
        id: get_str(&r, "id"),
        account_id: get_str(&r, "account_id"),
        session_id: get_str(&r, "session_id"),
        at: get_str(&r, "at"),
        event_type: get_str(&r, "event_type"),
        target_type: get_str(&r, "target_type"),
        target_id: get_str(&r, "target_id"),
        meta: get_str(&r, "meta"),
    }
}
