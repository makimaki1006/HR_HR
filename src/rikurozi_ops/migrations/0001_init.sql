-- RL01: リクロジ FS・CS データ基盤の骨組み。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.1〜§3.4（表）と §4（RL01 のビュー 4 本）。
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ、業務日 *_date / day は日本時間の YYYY-MM-DD、
--         月 month は YYYY-MM、真偽は INTEGER 0/1。すべて STRICT。外部キーは接続のたびに
--         PRAGMA foreign_keys = ON で有効にする（マイグレーションの中では変えない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。

-- ============================================================
-- §3.1 組織・暦・指標
-- ============================================================

CREATE TABLE ops_units (
  unit_id TEXT PRIMARY KEY NOT NULL,
  name TEXT NOT NULL,
  department TEXT NOT NULL CHECK (department IN ('fs', 'bpo', 'cs')),
  active_from TEXT NOT NULL,
  active_to TEXT
) STRICT;

CREATE TABLE ops_members (
  member_id TEXT PRIMARY KEY NOT NULL,
  display_name TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('player', 'unit_lead', 'manager')),
  department TEXT NOT NULL CHECK (department IN ('fs', 'bpo', 'cs')),
  cohort TEXT,
  joined_on TEXT,
  left_on TEXT
) STRICT;

CREATE TABLE ops_member_identities (
  source TEXT NOT NULL CHECK (source IN ('hubspot_owner', 'zoom_user', 'zoom_phone_user', 'google')),
  external_id TEXT NOT NULL,
  member_id TEXT NOT NULL REFERENCES ops_members (member_id),
  PRIMARY KEY (source, external_id)
) STRICT;

CREATE TABLE ops_unit_memberships (
  member_id TEXT NOT NULL REFERENCES ops_members (member_id),
  unit_id TEXT NOT NULL REFERENCES ops_units (unit_id),
  valid_from TEXT NOT NULL,
  valid_to TEXT CHECK (valid_to IS NULL OR valid_to > valid_from),
  PRIMARY KEY (member_id, valid_from)
) STRICT;

-- 同じメンバーの期間の重なりは書き込みのときに拒否する（設計 §3.1、レビュー指摘 必-5）。
-- 異動日は 前.valid_to = 次.valid_from で重ならない。
CREATE TRIGGER ops_unit_memberships_no_overlap_ins
BEFORE INSERT ON ops_unit_memberships
WHEN EXISTS (
  SELECT 1 FROM ops_unit_memberships m
  WHERE m.member_id = NEW.member_id
    AND (NEW.valid_to IS NULL OR m.valid_from < NEW.valid_to)
    AND (m.valid_to IS NULL OR NEW.valid_from < m.valid_to)
)
BEGIN
  SELECT RAISE(ABORT, 'ops_unit_membership_overlap');
END;

CREATE TRIGGER ops_unit_memberships_no_overlap_upd
BEFORE UPDATE ON ops_unit_memberships
WHEN EXISTS (
  SELECT 1 FROM ops_unit_memberships m
  WHERE m.member_id = NEW.member_id
    AND m.rowid <> OLD.rowid
    AND (NEW.valid_to IS NULL OR m.valid_from < NEW.valid_to)
    AND (m.valid_to IS NULL OR NEW.valid_from < m.valid_to)
)
BEGIN
  SELECT RAISE(ABORT, 'ops_unit_membership_overlap');
END;

CREATE TABLE ops_calendar_days (
  day TEXT PRIMARY KEY NOT NULL,
  month TEXT NOT NULL,
  is_business_day INTEGER NOT NULL CHECK (is_business_day IN (0, 1)),
  note TEXT
) STRICT;

CREATE TABLE ops_metrics (
  metric TEXT PRIMARY KEY NOT NULL,
  label TEXT NOT NULL
) STRICT;

-- 指標の数え方の版（レビュー指摘 直-1）。版は書き換えない。
CREATE TABLE ops_metric_definitions (
  metric TEXT NOT NULL REFERENCES ops_metrics (metric),
  version INTEGER NOT NULL CHECK (version >= 1),
  source TEXT NOT NULL,
  valid_from_month TEXT NOT NULL,
  valid_to_month TEXT,
  reference TEXT,
  note TEXT,
  PRIMARY KEY (metric, version)
) STRICT;

-- 同じ指標で版の期間が重なる INSERT を拒否する。期間は [valid_from_month, valid_to_month)。
CREATE TRIGGER ops_metric_definitions_no_overlap_ins
BEFORE INSERT ON ops_metric_definitions
WHEN EXISTS (
  SELECT 1 FROM ops_metric_definitions d
  WHERE d.metric = NEW.metric
    AND (NEW.valid_to_month IS NULL OR d.valid_from_month < NEW.valid_to_month)
    AND (d.valid_to_month IS NULL OR NEW.valid_from_month < d.valid_to_month)
)
BEGIN
  SELECT RAISE(ABORT, 'ops_metric_definition_overlap');
END;

-- metric・version・source・valid_from_month の書き換えを拒否する。
-- valid_to_month は「元が NULL で、新しい値が valid_from_month より後」のときだけ通す（今の版を閉じる）。
CREATE TRIGGER ops_metric_definitions_immutable_upd
BEFORE UPDATE ON ops_metric_definitions
WHEN NEW.metric <> OLD.metric
  OR NEW.version <> OLD.version
  OR NEW.source <> OLD.source
  OR NEW.valid_from_month <> OLD.valid_from_month
  OR (
    NEW.valid_to_month IS NOT OLD.valid_to_month
    AND NOT (
      OLD.valid_to_month IS NULL
      AND NEW.valid_to_month IS NOT NULL
      AND NEW.valid_to_month > OLD.valid_from_month
    )
  )
BEGIN
  SELECT RAISE(ABORT, 'ops_metric_definition_immutable');
END;

-- 終了月が開始月以前の版（該当する月が 1 つもない版）は入れられない。UPDATE で閉じるときの規則と揃える。
CREATE TRIGGER ops_metric_definitions_month_order_ins
BEFORE INSERT ON ops_metric_definitions
WHEN NEW.valid_to_month IS NOT NULL AND NEW.valid_to_month <= NEW.valid_from_month
BEGIN
  SELECT RAISE(ABORT, 'ops_metric_definition_month_order');
END;

CREATE TABLE ops_settings (
  key TEXT PRIMARY KEY NOT NULL,
  value TEXT NOT NULL,
  note TEXT
) STRICT;

CREATE TABLE ops_monthly_targets (
  month TEXT NOT NULL,
  scope_type TEXT NOT NULL CHECK (scope_type IN ('member', 'unit', 'department')),
  scope_id TEXT NOT NULL,
  metric TEXT NOT NULL REFERENCES ops_metrics (metric),
  target_value INTEGER NOT NULL CHECK (target_value >= 0),
  PRIMARY KEY (month, scope_type, scope_id, metric)
) STRICT;

-- ============================================================
-- §3.2 raw
-- ============================================================

CREATE TABLE ops_raw_records (
  raw_id INTEGER PRIMARY KEY,
  source TEXT NOT NULL CHECK (source IN ('hubspot', 'zoom_phone', 'zoom_meeting', 'sheet', 'manual')),
  object_type TEXT NOT NULL,
  external_id TEXT NOT NULL,
  payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
  source_updated_at TEXT,
  fetched_at TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('applied', 'rejected', 'pending_ref')),
  error_code TEXT,
  UNIQUE (source, object_type, external_id)
) STRICT;

-- ============================================================
-- §3.3 顧客・リスト・取引
-- ============================================================

CREATE TABLE ops_companies (
  company_id INTEGER PRIMARY KEY,
  hubspot_company_id TEXT UNIQUE,
  name TEXT NOT NULL
) STRICT;

CREATE TABLE ops_lists (
  list_id INTEGER PRIMARY KEY,
  list_key TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  segment TEXT
) STRICT;

CREATE TABLE ops_list_sources (
  source TEXT NOT NULL CHECK (source IN ('hubspot_pipeline', 'hubspot_import', 'manual')),
  source_key TEXT NOT NULL,
  list_id INTEGER NOT NULL REFERENCES ops_lists (list_id),
  PRIMARY KEY (source, source_key)
) STRICT;

CREATE TABLE ops_list_batches (
  batch_id INTEGER PRIMARY KEY,
  list_id INTEGER NOT NULL REFERENCES ops_lists (list_id),
  batch_key TEXT NOT NULL,
  distributed_on TEXT NOT NULL,
  closes_on TEXT,
  UNIQUE (list_id, batch_key)
) STRICT;

CREATE TABLE ops_deals (
  deal_id INTEGER PRIMARY KEY,
  hubspot_deal_id TEXT UNIQUE,
  company_id INTEGER REFERENCES ops_companies (company_id),
  name TEXT NOT NULL,
  pipeline TEXT NOT NULL,
  stage TEXT NOT NULL,
  owner_member_id TEXT REFERENCES ops_members (member_id),
  created_at TEXT NOT NULL
) STRICT;

CREATE TABLE ops_list_batch_deals (
  batch_id INTEGER NOT NULL REFERENCES ops_list_batches (batch_id),
  deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  member_id TEXT REFERENCES ops_members (member_id),
  PRIMARY KEY (batch_id, deal_id)
) STRICT;

CREATE TABLE ops_deal_stage_history (
  deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  pipeline TEXT NOT NULL,
  stage TEXT NOT NULL,
  entered_at TEXT NOT NULL,
  entered_date TEXT NOT NULL,
  PRIMARY KEY (deal_id, stage, entered_at)
) STRICT;

CREATE TABLE ops_deal_roles (
  deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  role TEXT NOT NULL CHECK (
    role IN ('owner', 'consultant', 'appointment_setter', 'bpo_appointment_setter', 'contact_recorder')
  ),
  member_id TEXT REFERENCES ops_members (member_id),
  external_owner_id TEXT,
  valid_from_at TEXT NOT NULL,
  PRIMARY KEY (deal_id, role, valid_from_at)
) STRICT;

CREATE INDEX ops_deal_roles_deal_role ON ops_deal_roles (deal_id, role);

CREATE TABLE ops_deal_links (
  from_deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  to_deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  link_type TEXT NOT NULL CHECK (link_type IN ('accounting', 'renewal', 'option', 'other')),
  source TEXT NOT NULL,
  PRIMARY KEY (from_deal_id, to_deal_id, link_type),
  CHECK (from_deal_id <> to_deal_id)
) STRICT;

-- ============================================================
-- §3.4 商流の出来事と活動
-- ============================================================

CREATE TABLE ops_funnel_events (
  event_id INTEGER PRIMARY KEY,
  deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  member_id TEXT REFERENCES ops_members (member_id),
  event_type TEXT NOT NULL CHECK (
    event_type IN ('contact', 'appointment', 'appointment_cancelled', 'meeting_held', 'yomi', 'won', 'lost')
  ),
  occurred_at TEXT NOT NULL,
  occurred_date TEXT NOT NULL,
  decision_level TEXT CHECK (decision_level IN ('person', 'decider', 'approver')),
  agreed INTEGER CHECK (agreed IN (0, 1)),
  detail TEXT,
  source TEXT NOT NULL CHECK (source IN ('hubspot', 'zoom_phone', 'zoom_meeting', 'manual')),
  source_event_key TEXT NOT NULL,
  UNIQUE (source, source_event_key)
) STRICT;

CREATE INDEX ops_funnel_events_date_member ON ops_funnel_events (occurred_date, member_id);
CREATE INDEX ops_funnel_events_deal ON ops_funnel_events (deal_id);

CREATE TABLE ops_activities (
  activity_id INTEGER PRIMARY KEY,
  source TEXT NOT NULL CHECK (source IN ('hubspot', 'zoom_phone', 'zoom_meeting')),
  source_activity_id TEXT NOT NULL,
  activity_type TEXT NOT NULL CHECK (activity_type IN ('call', 'meeting', 'email', 'note', 'task')),
  member_id TEXT REFERENCES ops_members (member_id),
  deal_id INTEGER REFERENCES ops_deals (deal_id),
  company_id INTEGER REFERENCES ops_companies (company_id),
  occurred_at TEXT NOT NULL,
  occurred_date TEXT NOT NULL,
  duration_sec INTEGER CHECK (duration_sec IS NULL OR duration_sec >= 0),
  direction TEXT CHECK (direction IN ('outbound', 'inbound')),
  call_result TEXT CHECK (call_result IN ('connected', 'no_answer', 'busy', 'voicemail', 'other')),
  counterpart_tail TEXT,
  deal_via TEXT CHECK (deal_via IN ('direct', 'contact')),
  raw_id INTEGER REFERENCES ops_raw_records (raw_id),
  UNIQUE (source, source_activity_id)
) STRICT;

CREATE INDEX ops_activities_date_member ON ops_activities (occurred_date, member_id);
CREATE INDEX ops_activities_deal ON ops_activities (deal_id);

CREATE TABLE ops_activity_bodies (
  activity_id INTEGER PRIMARY KEY REFERENCES ops_activities (activity_id),
  body_text TEXT NOT NULL
) STRICT;

-- Zoom Phone と HubSpot の通話の対応（表は RL01、作るのは RL04）。
CREATE TABLE ops_call_matches (
  zoom_activity_id INTEGER PRIMARY KEY REFERENCES ops_activities (activity_id),
  hubspot_activity_id INTEGER NOT NULL UNIQUE REFERENCES ops_activities (activity_id),
  method TEXT NOT NULL,
  matched_at TEXT NOT NULL
) STRICT;

-- ============================================================
-- 初期値（設計 §3.1・§3.4）
-- ============================================================

INSERT OR IGNORE INTO ops_metrics (metric, label) VALUES
  ('calls', '架電数'),
  ('connected_calls', 'つながった架電'),
  ('contacts', '接触数'),
  ('decision_maker_contacts', '決定者以上との接触'),
  ('appointments', 'アポ数'),
  ('meetings_held', '商談数'),
  ('yomi', 'ヨミ数'),
  ('won', '成約数'),
  ('lost', '失注数');

-- 版 1（valid_from_month = '2026-01'、valid_to_month は NULL）。reference は空。
INSERT OR IGNORE INTO ops_metric_definitions
  (metric, version, source, valid_from_month, valid_to_month, reference, note) VALUES
  ('calls', 1, 'zoom_phone', '2026-01', NULL, '', NULL),
  ('connected_calls', 1, 'zoom_phone', '2026-01', NULL, '', NULL),
  ('contacts', 1, 'hubspot', '2026-01', NULL, '', NULL),
  ('decision_maker_contacts', 1, 'hubspot', '2026-01', NULL, '', NULL),
  ('appointments', 1, 'hubspot', '2026-01', NULL, '', NULL),
  ('meetings_held', 1, 'hubspot', '2026-01', NULL, '', NULL),
  ('yomi', 1, 'hubspot', '2026-01', NULL, '', NULL),
  ('won', 1, 'hubspot', '2026-01', NULL, '', NULL),
  ('lost', 1, 'hubspot', '2026-01', NULL, '', NULL);

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('funnel.rule_version', '1', '集計に使う出来事の決まりの版');

-- ============================================================
-- §4 ビュー（RL01 の 4 本）
-- ============================================================

-- 業務日 × メンバー（9 指標のどれかが 1 以上の日だけ）。
-- 日は暦から作らず、活動・出来事の業務日から作る（レビュー指摘 必-5）。
-- 数える元（source）は ops_metric_definitions の、その業務日の月に有効な版から引く。
-- 出来事の版（PR #602 レビュー 必-3）: 手で入れた出来事と、
-- ops_settings の funnel.rule_version と同じ版で作った出来事だけを数える。
-- 設定 funnel.rule_version が無い・形が違う（1 以上の整数でない）ときは、黙って 0 行にせず、
-- ビューを読んだ時点でエラーにする（設計 §3.1「値が無い・形が違うときはエラーにする」）。
-- SQLite のビューでは RAISE が使えないので、json() に壊れた値を渡してエラーを起こす。
CREATE VIEW ops_v_member_daily_metrics AS
WITH settings_guard AS (
  SELECT json(
    CASE WHEN EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.rule_version'
        AND value GLOB '[1-9]*'
        AND value NOT GLOB '*[^0-9]*'
    ) THEN '1' ELSE 'ops_setting_invalid' END
  ) AS ok
),
activity_counts AS (
  SELECT
    a.occurred_date AS day,
    a.member_id AS member_id,
    d.metric AS metric,
    COUNT(*) AS n
  FROM ops_activities a
  JOIN ops_metric_definitions d
    ON d.metric IN ('calls', 'connected_calls')
   AND d.source = a.source
   AND d.valid_from_month <= substr(a.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(a.occurred_date, 1, 7) < d.valid_to_month)
  WHERE a.member_id IS NOT NULL
    AND a.activity_type = 'call'
    AND a.direction = 'outbound'
    AND (d.metric = 'calls' OR a.call_result = 'connected')
  GROUP BY a.occurred_date, a.member_id, d.metric
),
event_counts AS (
  SELECT
    e.occurred_date AS day,
    e.member_id AS member_id,
    d.metric AS metric,
    COUNT(*) AS n
  FROM ops_funnel_events e
  JOIN ops_metric_definitions d
    ON d.source = e.source
   AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
  WHERE e.member_id IS NOT NULL
    AND (
      (d.metric = 'contacts' AND e.event_type = 'contact')
      OR (
        d.metric = 'decision_maker_contacts'
        AND e.event_type = 'contact'
        AND e.decision_level IN ('decider', 'approver')
      )
      OR (d.metric = 'appointments' AND e.event_type = 'appointment')
      OR (d.metric = 'meetings_held' AND e.event_type = 'meeting_held')
      OR (d.metric = 'yomi' AND e.event_type = 'yomi')
      OR (d.metric = 'won' AND e.event_type = 'won')
      OR (d.metric = 'lost' AND e.event_type = 'lost')
    )
    AND (
      substr(e.source_event_key, 1, 8) <> 'derive:v'
      OR substr(
        e.source_event_key,
        1,
        length('derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':')
      ) = 'derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':'
    )
  GROUP BY e.occurred_date, e.member_id, d.metric
),
counts AS (
  SELECT day, member_id, metric, n FROM activity_counts
  UNION ALL
  SELECT day, member_id, metric, n FROM event_counts
),
daily AS (
  SELECT
    day,
    member_id,
    COALESCE(SUM(CASE WHEN metric = 'calls' THEN n END), 0) AS calls,
    COALESCE(SUM(CASE WHEN metric = 'connected_calls' THEN n END), 0) AS connected_calls,
    COALESCE(SUM(CASE WHEN metric = 'contacts' THEN n END), 0) AS contacts,
    COALESCE(SUM(CASE WHEN metric = 'decision_maker_contacts' THEN n END), 0) AS decision_maker_contacts,
    COALESCE(SUM(CASE WHEN metric = 'appointments' THEN n END), 0) AS appointments,
    COALESCE(SUM(CASE WHEN metric = 'meetings_held' THEN n END), 0) AS meetings_held,
    COALESCE(SUM(CASE WHEN metric = 'yomi' THEN n END), 0) AS yomi,
    COALESCE(SUM(CASE WHEN metric = 'won' THEN n END), 0) AS won,
    COALESCE(SUM(CASE WHEN metric = 'lost' THEN n END), 0) AS lost
  FROM counts
  GROUP BY day, member_id
)
SELECT
  daily.day AS day,
  daily.member_id AS member_id,
  (
    SELECT m.unit_id
    FROM ops_unit_memberships m
    WHERE m.member_id = daily.member_id
      AND m.valid_from <= daily.day
      AND (m.valid_to IS NULL OR daily.day < m.valid_to)
    ORDER BY m.valid_from DESC
    LIMIT 1
  ) AS unit_id,
  daily.calls AS calls,
  daily.connected_calls AS connected_calls,
  daily.contacts AS contacts,
  daily.decision_maker_contacts AS decision_maker_contacts,
  daily.appointments AS appointments,
  daily.meetings_held AS meetings_held,
  daily.yomi AS yomi,
  daily.won AS won,
  daily.lost AS lost
FROM daily, settings_guard
WHERE settings_guard.ok = '1'
  AND daily.calls + daily.connected_calls + daily.contacts + daily.decision_maker_contacts
  + daily.appointments + daily.meetings_held + daily.yomi + daily.won + daily.lost > 0;

-- 業務日 × ユニット（その日の所属で合計。所属が決まらない日は除く）。
CREATE VIEW ops_v_unit_daily_metrics AS
SELECT
  day AS day,
  unit_id AS unit_id,
  SUM(calls) AS calls,
  SUM(connected_calls) AS connected_calls,
  SUM(contacts) AS contacts,
  SUM(decision_maker_contacts) AS decision_maker_contacts,
  SUM(appointments) AS appointments,
  SUM(meetings_held) AS meetings_held,
  SUM(yomi) AS yomi,
  SUM(won) AS won,
  SUM(lost) AS lost
FROM ops_v_member_daily_metrics
WHERE unit_id IS NOT NULL
GROUP BY day, unit_id;

-- 担当者が対応表に無い活動（member_id が NULL）の件数。
CREATE VIEW ops_v_unmapped_activities AS
SELECT
  occurred_date AS day,
  source AS source,
  activity_type AS activity_type,
  COUNT(*) AS activity_count
FROM ops_activities
WHERE member_id IS NULL
GROUP BY occurred_date, source, activity_type;

-- 暦に無いのに活動・出来事がある業務日。
CREATE VIEW ops_v_calendar_gaps AS
SELECT DISTINCT d.day AS day
FROM (
  SELECT occurred_date AS day FROM ops_activities
  UNION
  SELECT occurred_date AS day FROM ops_funnel_events
) d
WHERE NOT EXISTS (SELECT 1 FROM ops_calendar_days c WHERE c.day = d.day);
