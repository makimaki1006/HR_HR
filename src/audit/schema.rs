//! 監査DBテーブル初期化 (CREATE TABLE IF NOT EXISTS)
//!
//! アプリ起動時に1度呼ぶ。冪等なので複数回呼んでも安全。

use crate::db::turso_http::TursoDb;

/// 全テーブル + インデックスを作成
pub fn ensure_audit_tables(turso: &TursoDb) -> Result<(), String> {
    for sql in TABLE_DDL.iter().chain(INDEX_DDL.iter()) {
        turso
            .execute(sql, &[])
            .map_err(|e| format!("audit schema failed on `{sql}`: {e}"))?;
    }
    if crate::crm::email::tracking::enabled_from_env() {
        crate::crm::email::tracking::ensure_tables(turso)?;
    }
    tracing::info!(
        "audit tables ensured (accounts/login_sessions/activity_logs/crm_pending_operations/job_copy_draft_operations)"
    );
    Ok(())
}

const TABLE_DDL: &[&str] = &[
    // ADR-033: トークの振り返り。1 行 = 1 Call の判定結果。文字起こしの全文は持たない (画面で Zoom から取り直す)。
    // status: pending_transcript (文字起こし待ち) / judged / unavailable (録音・文字起こしが取れない) / failed
    r#"CREATE TABLE IF NOT EXISTS call_talk_reviews (
        hubspot_call_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, call_at TEXT NOT NULL,
        duration_sec INTEGER NOT NULL, zoom_call_log_id TEXT, status TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0, next_retry_at TEXT, checks_version TEXT, model TEXT,
        outcome TEXT, reached_person INTEGER, reception INTEGER, first_date_turn INTEGER,
        items TEXT, summary TEXT, note TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
    )"#,
    // トークの振り返り: 接触・日程切りの印。1 行 = つながった発信 1 本 (Zoom の通話ログ ID)。
    // status: pending (文字起こし待ち・未判定) / judged / unavailable (録音・文字起こしが取れない)
    r#"CREATE TABLE IF NOT EXISTS call_contact_marks (
        zoom_call_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, call_at TEXT NOT NULL,
        connected INTEGER NOT NULL DEFAULT 1, status TEXT NOT NULL,
        contacted INTEGER, date_proposals INTEGER,
        attempts INTEGER NOT NULL DEFAULT 0, next_retry_at TEXT,
        created_at TEXT NOT NULL, updated_at TEXT NOT NULL
    )"#,
    // トークの振り返り: アポの控え。1 行 = 取引 1 件がアポ日確定に入った JST の日 1 日。入れた行は書き換えない
    r#"CREATE TABLE IF NOT EXISTS talk_apo_events (
        deal_id TEXT NOT NULL, entered_day TEXT NOT NULL, stage TEXT NOT NULL,
        entered_ms INTEGER NOT NULL, owner_id TEXT NOT NULL, source TEXT NOT NULL,
        created_at TEXT NOT NULL, PRIMARY KEY(deal_id, entered_day)
    )"#,
    // ADR-032: empty deal/key is the daily completion marker, including zero flags.
    r#"CREATE TABLE IF NOT EXISTS consulting_deal_flags (
        data_day TEXT NOT NULL, deal_id TEXT NOT NULL, flag_key TEXT NOT NULL,
        since_day TEXT NOT NULL, PRIMARY KEY(data_day, deal_id, flag_key)
    )"#,
    // コンサルKPI: 顧客情報を持たない、データの日ごとの担当者別件数。
    r#"CREATE TABLE IF NOT EXISTS consulting_team_counts (
        data_day TEXT NOT NULL, consultant TEXT NOT NULL, metric TEXT NOT NULL,
        count INTEGER NOT NULL CHECK(count >= 0),
        PRIMARY KEY(data_day, consultant, metric)
    )"#,
    // ADR-029: 再生成可能な一覧のキャッシュ。最後の分割行と旧世代の削除は同一文で確定する。
    r#"CREATE TABLE IF NOT EXISTS job_copy_index_snapshots (
        generation TEXT NOT NULL, version INTEGER NOT NULL, built_at TEXT NOT NULL,
        part INTEGER NOT NULL, total INTEGER NOT NULL CHECK(total BETWEEN 1 AND 128),
        payload TEXT NOT NULL, PRIMARY KEY(generation, part),
        CHECK(part >= 0 AND part < total)
    )"#,
    r#"CREATE TRIGGER IF NOT EXISTS job_copy_index_snapshot_complete
    AFTER INSERT ON job_copy_index_snapshots
    WHEN NEW.part = NEW.total - 1 AND
        (SELECT COUNT(*) FROM job_copy_index_snapshots WHERE generation = NEW.generation) = NEW.total
    BEGIN
        DELETE FROM job_copy_index_snapshots WHERE generation <> NEW.generation;
    END"#,
    // ADR-030: disposable reports; preserve the previous generation until the final part.
    r#"CREATE TABLE IF NOT EXISTS job_copy_recent_snapshots (
        generation TEXT NOT NULL, version INTEGER NOT NULL, built_at TEXT NOT NULL,
        part INTEGER NOT NULL, total INTEGER NOT NULL CHECK(total BETWEEN 1 AND 128),
        payload TEXT NOT NULL, PRIMARY KEY(generation, part),
        CHECK(part >= 0 AND part < total)
    )"#,
    r#"CREATE TRIGGER IF NOT EXISTS job_copy_recent_snapshots_complete
    AFTER INSERT ON job_copy_recent_snapshots
    WHEN NEW.part = NEW.total - 1 AND
        (SELECT COUNT(*) FROM job_copy_recent_snapshots WHERE generation = NEW.generation) = NEW.total
    BEGIN
        DELETE FROM job_copy_recent_snapshots WHERE generation <> NEW.generation;
    END"#,
    r#"CREATE TABLE IF NOT EXISTS job_copy_todo_fact_snapshots (
        generation TEXT NOT NULL, version INTEGER NOT NULL, built_at TEXT NOT NULL,
        part INTEGER NOT NULL, total INTEGER NOT NULL CHECK(total BETWEEN 1 AND 128),
        payload TEXT NOT NULL, PRIMARY KEY(generation, part),
        CHECK(part >= 0 AND part < total)
    )"#,
    r#"CREATE TRIGGER IF NOT EXISTS job_copy_todo_fact_snapshots_complete
    AFTER INSERT ON job_copy_todo_fact_snapshots
    WHEN NEW.part = NEW.total - 1 AND
        (SELECT COUNT(*) FROM job_copy_todo_fact_snapshots WHERE generation = NEW.generation) = NEW.total
    BEGIN
        DELETE FROM job_copy_todo_fact_snapshots WHERE generation <> NEW.generation;
    END"#,
    // ADR-040: 求人の自動作成の実行と結果 (1 回 = 1 行、結果は JSON 文字列)。書き込みは開始と終了の 2 回。
    r#"CREATE TABLE IF NOT EXISTS jobgen_auto_runs (
        id TEXT PRIMARY KEY, stage TEXT NOT NULL CHECK(stage IN ('first','full')), title TEXT NOT NULL,
        created_by TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
        status TEXT NOT NULL CHECK(status IN ('running','done','failed')), base_run_id TEXT NOT NULL,
        error TEXT NOT NULL, result TEXT NOT NULL
    )"#,
    // ADR-040 追記 (2026-12-22): 求人の自動作成の実行を、案件管理の案件 (HubSpot の取引 ID) に結び付ける。
    // 案件から始めた実行だけ 1 行。行が無い実行は案件なし (従来の使い方)。既存の表には列を足さない。
    r#"CREATE TABLE IF NOT EXISTS jobgen_auto_run_deals (
        run_id TEXT PRIMARY KEY, deal_id TEXT NOT NULL
    )"#,
    "CREATE INDEX IF NOT EXISTS idx_jobgen_auto_run_deals_deal ON jobgen_auto_run_deals(deal_id)",
    // ADR-034: 案件管理の記録欄 (検証記録・要因メモ・外部文面)。求人 ID x 欄の種類で 1 行。HubSpot の業務データは持たない。
    r#"CREATE TABLE IF NOT EXISTS job_copy_listing_notes (
        listing_id TEXT NOT NULL, field TEXT NOT NULL CHECK(field IN ('review','factor','incoming')),
        value TEXT NOT NULL, updated_by TEXT NOT NULL, updated_at TEXT NOT NULL,
        PRIMARY KEY(listing_id, field)
    )"#,
    // ADR-042: 転載案 (HRハッカーの求人から作った、別の媒体の入力の形の案)。元の求人 x 媒体で 1 行。
    // source は作ったときの元の求人の控え。HubSpot・媒体には書かない。
    r#"CREATE TABLE IF NOT EXISTS job_copy_transfer_drafts (
        source_listing_id TEXT NOT NULL, medium TEXT NOT NULL,
        source TEXT NOT NULL, field_values TEXT NOT NULL,
        account TEXT NOT NULL, confirmation TEXT,
        created_by TEXT NOT NULL, created_at TEXT NOT NULL,
        updated_by TEXT NOT NULL, updated_at TEXT NOT NULL,
        PRIMARY KEY(source_listing_id, medium)
    )"#,
    // ADR-042: 転載案を媒体に入れた記録。足すだけで、書き換えも消しもしない（取り消しも 1 行足す）。
    // 応募者や顧客の担当者の情報は入れない。
    r#"CREATE TABLE IF NOT EXISTS job_copy_transfer_posts (
        id TEXT PRIMARY KEY, source_listing_id TEXT NOT NULL, medium TEXT NOT NULL,
        kind TEXT NOT NULL CHECK(kind IN ('started','posted','voided')),
        visibility TEXT NOT NULL CHECK(visibility IN ('','private','public')),
        media_ref TEXT NOT NULL, voids TEXT NOT NULL,
        by_email TEXT NOT NULL, at TEXT NOT NULL
    )"#,
    "CREATE INDEX IF NOT EXISTS job_copy_transfer_posts_listing ON job_copy_transfer_posts(source_listing_id)",
    // ADR-050: 毎朝の知らせの DM を送った記録。1 行 = 宛先 1 人の 1 日 (JST)。送る前に行を取り、取れた人だけが送る。
    // seen は「前と比べて新しいもの」を決めるための番号・会社名の要約値と日付だけ (会社名・文面は持たない)。
    // recipient = '#switch' の行は、動かし始めた・止めた時刻 (day に時刻、status に on / off)。
    r#"CREATE TABLE IF NOT EXISTS notice_dm_sends (
        day TEXT NOT NULL, recipient TEXT NOT NULL,
        status TEXT NOT NULL CHECK(status IN ('sending','sent','unknown','failed','quiet','on','off')),
        claim TEXT NOT NULL, note TEXT NOT NULL, seen TEXT NOT NULL,
        created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
        PRIMARY KEY(day, recipient)
    )"#,
    r#"CREATE TABLE IF NOT EXISTS crm_saved_views (
        id TEXT PRIMARY KEY, creator_email TEXT NOT NULL, name TEXT NOT NULL,
        scope TEXT NOT NULL CHECK(scope IN ('private','shared')), query TEXT NOT NULL,
        position REAL NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
    )"#,
    "CREATE INDEX IF NOT EXISTS crm_saved_views_visibility ON crm_saved_views(scope, creator_email)",
    // ADR-028: 架電画面の成績の帯に出す項目の個人設定 (1 人 1 行、JSON 文字列)。HubSpot の業務データは持たない。
    r#"CREATE TABLE IF NOT EXISTS crm_metric_prefs (
        email TEXT PRIMARY KEY, prefs TEXT NOT NULL, updated_at TEXT NOT NULL
    )"#,
    r#"CREATE TABLE IF NOT EXISTS crm_role_property_layouts (
        role TEXT NOT NULL, object_type TEXT NOT NULL, properties TEXT NOT NULL,
        updated_by TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY(role, object_type)
    )"#,
    // ADR-022: per-operator Gmail sync cursor only, not mailbox/business content.
    r#"CREATE TABLE IF NOT EXISTS crm_gmail_reply_cursors (
        operator_email TEXT PRIMARY KEY, history_id TEXT NOT NULL
    )"#,
    // ADR-022: reply deduplication/leases and consent health, not a CRM history copy.
    r#"CREATE TABLE IF NOT EXISTS crm_gmail_reply_receipts (
        message_id TEXT PRIMARY KEY, operation_id TEXT NOT NULL UNIQUE,
        claimed_by TEXT NOT NULL DEFAULT '', claim_until TEXT NOT NULL DEFAULT ''
    )"#,
    r#"CREATE TABLE IF NOT EXISTS crm_gmail_reply_status (
        operator_email TEXT PRIMARY KEY, last_checked_at TEXT, last_imported_at TEXT,
        expired_grant_at TEXT
    )"#,
    // Gmail credentials only; email business history remains in HubSpot.
    r#"CREATE TABLE IF NOT EXISTS crm_gmail_grants (
        operator_email TEXT PRIMARY KEY, encrypted_refresh_token TEXT NOT NULL,
        scopes TEXT NOT NULL, granted_at TEXT NOT NULL, revoked_at TEXT
    )"#,
    // ADR-036: 顧客向け応募者画面の確認コードの送信元の Gmail 許可 (gmail.send だけ)。CRM の許可とは別の表・別の AAD
    r#"CREATE TABLE IF NOT EXISTS portal_mail_grants (
        sender_email TEXT PRIMARY KEY, encrypted_refresh_token TEXT NOT NULL,
        scopes TEXT NOT NULL, granted_at TEXT NOT NULL, revoked_at TEXT
    )"#,
    // ADR-037: 応募の日付を載せる管理用カレンダーの Google 許可 (calendar.events だけ)。CRM・顧客画面の許可とは別の表・別の AAD
    r#"CREATE TABLE IF NOT EXISTS applicant_calendar_grants (
        account_email TEXT PRIMARY KEY, encrypted_refresh_token TEXT NOT NULL,
        scopes TEXT NOT NULL, granted_at TEXT NOT NULL, revoked_at TEXT
    )"#,
    // ADR-051: 流れの見張り役の設定 (決まりの表・役割の対応) と「済み」の印。「やること」そのものは保存しない
    r#"CREATE TABLE IF NOT EXISTS flow_settings (
        key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_by TEXT NOT NULL, updated_at TEXT NOT NULL
    )"#,
    r#"CREATE TABLE IF NOT EXISTS flow_task_marks (
        key TEXT PRIMARY KEY, marked_by TEXT NOT NULL, marked_at TEXT NOT NULL
    )"#,
    // ADR-051 補足: 下書きから押した動きを一度だけにする記録 (1 年で消す) と、HubSpot に項目を作らずに持つ記録
    r#"CREATE TABLE IF NOT EXISTS flow_actions (
        action_key TEXT PRIMARY KEY, task_key TEXT NOT NULL, drafter TEXT NOT NULL, draft_id TEXT NOT NULL,
        state TEXT NOT NULL, claim TEXT NOT NULL, by_email TEXT NOT NULL,
        reserved_at TEXT NOT NULL, updated_at TEXT NOT NULL, result TEXT NOT NULL,
        kind TEXT NOT NULL, choice TEXT NOT NULL, choice_label TEXT NOT NULL,
        settled_by TEXT NOT NULL, settled_at TEXT NOT NULL
    )"#,
    // 練習の枠の実行の記録。1 回の実行に 1 行 (1 年で消す)。今の結果は flow_actions が正
    r#"CREATE TABLE IF NOT EXISTS flow_practice_log (
        op_id TEXT PRIMARY KEY, deal_id TEXT NOT NULL, task_key TEXT NOT NULL, drafter TEXT NOT NULL, draft_id TEXT NOT NULL,
        to_text TEXT NOT NULL, summary TEXT NOT NULL, by_email TEXT NOT NULL, started_at TEXT NOT NULL,
        result TEXT NOT NULL, made TEXT NOT NULL
    )"#,
    r#"CREATE TABLE IF NOT EXISTS flow_records (
        deal_id TEXT NOT NULL, kind TEXT NOT NULL, sub_id TEXT NOT NULL, value TEXT NOT NULL,
        by_email TEXT NOT NULL, at TEXT NOT NULL, PRIMARY KEY (deal_id, kind, sub_id)
    )"#,
    // D245: 応募の一次対応を分けた相手 (途中で人が変わらないように)。応募の番号・社員のメール・応募の日だけを持つ (60 日で消す)
    r#"CREATE TABLE IF NOT EXISTS flow_applicant_assignees (
        applicant_id TEXT PRIMARY KEY, email TEXT NOT NULL, day TEXT NOT NULL, assigned_at TEXT NOT NULL
    )"#,
    // D129: 商談で自社と先方が話した秒数 (1on1 の「話す割合」)。録画 1 本に 1 行。文字起こしの文・名前は持たない (1 年で消す)
    r#"CREATE TABLE IF NOT EXISTS deal_talk_shares (
        recording_uuid TEXT PRIMARY KEY, deal_id TEXT NOT NULL, met_at TEXT NOT NULL,
        ours_sec INTEGER NOT NULL, theirs_sec INTEGER NOT NULL, unknown_sec INTEGER NOT NULL, saved_at TEXT NOT NULL
    )"#,
    // A10: アポの自動判定の結果を、HubSpot に書く前に「やること」で見るための控え。取引 1 件に 1 行 (1 年で消す)。
    // 持つのは区分・当たった条件の名前・電話の日時だけ。発言は下の表に分ける。理由の文は持たない
    r#"CREATE TABLE IF NOT EXISTS apo_judge_trials (
        deal_id TEXT PRIMARY KEY, entered_ms TEXT NOT NULL, grade TEXT NOT NULL, met TEXT NOT NULL,
        call_ms TEXT NOT NULL, judged_at TEXT NOT NULL
    )"#,
    // D305 (2027-01-02 オーナー決定): 上の判定の根拠にした先方の発言。取引 1 件に 1 行 (1 年で消す)。見せるのは取引の担当と管理者だけ
    r#"CREATE TABLE IF NOT EXISTS apo_judge_quotes (
        deal_id TEXT PRIMARY KEY, entered_ms TEXT NOT NULL, quotes TEXT NOT NULL, judged_at TEXT NOT NULL
    )"#,
    // 商談の下調べ。アポを取った後に作ったものを、商談まで残す。取引 1 件に 1 行 (90 日で消す)。
    // 持つのは確かめを通った文と引用だけで、文字起こしの全文は持たない
    r#"CREATE TABLE IF NOT EXISTS flow_meeting_preps (
        deal_id TEXT PRIMARY KEY, meeting_on TEXT NOT NULL, company_id TEXT NOT NULL, body TEXT NOT NULL,
        made_at TEXT NOT NULL
    )"#,
    // D151: 人が集めた Indeed の求人の一覧。調べもの 1 つに 1 行。求人は名前・勤務地・給与・URL だけを持つ (1 年で消す)
    r#"CREATE TABLE IF NOT EXISTS flow_indeed_sets (
        set_key TEXT PRIMARY KEY, base_key TEXT NOT NULL, kind TEXT NOT NULL, label TEXT NOT NULL, company_name TEXT NOT NULL,
        company_key TEXT, deal_id TEXT, items TEXT, items_at TEXT NOT NULL,
        searched INTEGER, search_done INTEGER, searched_at TEXT NOT NULL,
        imported_by TEXT NOT NULL, imported_at TEXT NOT NULL, file_name TEXT NOT NULL,
        assigned_by TEXT NOT NULL, assigned_at TEXT NOT NULL
    )"#,
    // D151: 職種×地域の Indeed の調べものを付けた取引 (ほかの取引にも付けられる。1 つの取引に 1 行)
    r#"CREATE TABLE IF NOT EXISTS flow_indeed_links (
        deal_id TEXT NOT NULL, set_key TEXT NOT NULL, linked_by TEXT NOT NULL, linked_at TEXT NOT NULL,
        PRIMARY KEY (deal_id, set_key)
    )"#,
    // D151: 会社の番号で出る Indeed の調べものを、この取引には出さない印 (入れ直しても戻らない)
    r#"CREATE TABLE IF NOT EXISTS flow_indeed_hidden (
        deal_id TEXT NOT NULL, set_key TEXT NOT NULL, hidden_by TEXT NOT NULL, hidden_at TEXT NOT NULL,
        PRIMARY KEY (deal_id, set_key)
    )"#,
    // 土台の止まりの見張り (2-14): GAS の心拍の最後の時刻。1 名前 1 行で、書くのは 6 時間おきまで
    r#"CREATE TABLE IF NOT EXISTS flow_heartbeats (name TEXT PRIMARY KEY, at TEXT NOT NULL)"#,
    // ADR-019: 求人本文の複製DBではなく、書き込みの再送と冪等性だけの台帳。
    r#"CREATE TABLE IF NOT EXISTS job_copy_draft_operations (
        operation_id TEXT PRIMARY KEY, operator_email TEXT NOT NULL, listing_id TEXT NOT NULL,
        payload TEXT NOT NULL, status TEXT NOT NULL, next_retry_at TEXT NOT NULL, updated_at TEXT NOT NULL
    )"#,
    // accounts: メール単位で 1 行。password_hash は持たず、既存の config ベース
    //           認証結果に対して upsert するだけの台帳。
    r#"CREATE TABLE IF NOT EXISTS accounts (
        id             TEXT PRIMARY KEY,
        email          TEXT NOT NULL UNIQUE,
        display_name   TEXT,
        company        TEXT,
        role           TEXT NOT NULL DEFAULT 'user',
        first_seen_at  TEXT NOT NULL,
        last_login_at  TEXT,
        login_count    INTEGER NOT NULL DEFAULT 0,
        disabled_at    TEXT
    )"#,
    // login_sessions: 成功/失敗の全試行を残す。失敗時は account_id=NULL、
    //                 attempted_email にメールを生で残して不正検知に備える。
    r#"CREATE TABLE IF NOT EXISTS login_sessions (
        id               TEXT PRIMARY KEY,
        account_id       TEXT,
        attempted_email  TEXT,
        started_at       TEXT NOT NULL,
        ended_at         TEXT,
        ip_hash          TEXT,
        user_agent       TEXT,
        login_method     TEXT NOT NULL,
        success          INTEGER NOT NULL,
        failure_reason   TEXT
    )"#,
    // activity_logs: 重要操作のみ記録。1年経過後は purge_old_activity で削除。
    r#"CREATE TABLE IF NOT EXISTS activity_logs (
        id          TEXT PRIMARY KEY,
        account_id  TEXT NOT NULL,
        session_id  TEXT,
        at          TEXT NOT NULL,
        event_type  TEXT NOT NULL,
        target_type TEXT,
        target_id   TEXT,
        meta        TEXT
    )"#,
    // crm_pending_operations: Headless CRM の書き込み (PATCH /api/crm/deals/{id}) の操作台帳 (ADR-018)。
    //   CRM のコピーではなく、HubSpot へ「まだ反映されていない / 反映した結果を再送時に返すための」操作だけを持つ。
    //   status: in_progress (送信中) / pending (一時障害で再送待ち) / saved / failed / discarded
    //   保存済み (saved) の行は冪等性 (同じ operation_id の再送で同じ結果を返す) のため数日残し、worker が消す。
    r#"CREATE TABLE IF NOT EXISTS crm_pending_operations (
        operation_id    TEXT PRIMARY KEY,
        operator_email  TEXT NOT NULL,
        deal_id         TEXT NOT NULL,
        object_refs     TEXT,
        payload         TEXT NOT NULL,
        status          TEXT NOT NULL,
        attempts        INTEGER NOT NULL DEFAULT 0,
        last_error_code TEXT,
        http_status     INTEGER,
        result_json     TEXT,
        next_retry_at   TEXT,
        created_at      TEXT NOT NULL,
        updated_at      TEXT NOT NULL
    )"#,
];

const INDEX_DDL: &[&str] = &[
    // D129: 1on1 の材料が週の商談の話した秒数を読む
    "CREATE INDEX IF NOT EXISTS idx_deal_talk_shares_met_at ON deal_talk_shares (met_at)",
    "CREATE INDEX IF NOT EXISTS idx_flow_indeed_sets_deal ON flow_indeed_sets(deal_id)",
    "CREATE INDEX IF NOT EXISTS idx_flow_indeed_sets_company ON flow_indeed_sets(company_key)",
    "CREATE INDEX IF NOT EXISTS idx_flow_indeed_sets_base ON flow_indeed_sets(base_key)",
    "CREATE INDEX IF NOT EXISTS idx_flow_indeed_links_set ON flow_indeed_links(set_key)",
    // 案件の記録の「直した人と前の値」。流れの記録の行だけの索引なので、ほかの操作の記録の書き込みは増えない
    "CREATE INDEX IF NOT EXISTS idx_activity_flow_record ON activity_logs(target_id, at) WHERE event_type = 'flow_record'",
    "CREATE INDEX IF NOT EXISTS idx_flow_actions_task ON flow_actions(task_key)",
    "CREATE INDEX IF NOT EXISTS idx_call_contact_marks_call_at ON call_contact_marks(call_at)",
    "CREATE INDEX IF NOT EXISTS idx_call_contact_marks_retry ON call_contact_marks(status, next_retry_at)",
    "CREATE INDEX IF NOT EXISTS idx_talk_apo_events_day ON talk_apo_events(entered_day, deal_id)",
    "CREATE INDEX IF NOT EXISTS idx_call_talk_reviews_call_at ON call_talk_reviews(call_at)",
    "CREATE INDEX IF NOT EXISTS idx_call_talk_reviews_retry ON call_talk_reviews(status, next_retry_at)",
    "CREATE INDEX IF NOT EXISTS idx_job_copy_draft_retry ON job_copy_draft_operations(status, next_retry_at)",
    "CREATE INDEX IF NOT EXISTS idx_accounts_email ON accounts(email)",
    "CREATE INDEX IF NOT EXISTS idx_sessions_account_started ON login_sessions(account_id, started_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_sessions_started ON login_sessions(started_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_activity_account_at ON activity_logs(account_id, at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_activity_at ON activity_logs(at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_crm_ops_status_retry ON crm_pending_operations(status, next_retry_at)",
];
