-- 決定 11（FS の数から CS の流れの取引を外す）の比べ方を、契約種別の半角の空白を無視する形にする。
-- 仕様: docs/architecture/rikurozi-ops-jan-mock-plan.md §5 の項目 11 の書き添え（2026-12-20。設計役の案・振り返りで見せる）
--
-- 本物の取引の契約種別は「CS - 」で始まる形（ハイフンの前後に半角の空白）で、
-- 設定 funnel.fs_exclude_contract_prefix の値「CS-」で始まらないため、外れる取引が無かった。
-- 取引の値と設定の値の両方から半角の空白（' '）を除いてから、頭が同じかを比べる。
-- 設定の値は変えない（「CS-」のまま。空白だけの値は空と同じで、外さない）。
--
-- 既存のマイグレーションは書き換えず、比べ方を使う 4 本のビューを作り直す。
-- 本体は次のマイグレーションの定義をそのまま写し、比べる 3 行だけを変えた:
--   ops_v_member_daily_metrics: 0014_provisional_decisions.sql
--   ops_v_member_daily_meeting_levels: 0019_meeting_levels.sql
--   ops_v_member_daily_yomi_levels・ops_v_member_daily_appointment_quality: 0023_quality_breakdown.sql
-- 更新漏れの候補（stale_export.rs）も同じ比べ方にした（コードの側）。

-- ============================================================
-- ops_v_member_daily_metrics（元: 0014_provisional_decisions.sql）
-- ============================================================

DROP VIEW ops_v_member_daily_metrics;

CREATE VIEW ops_v_member_daily_metrics AS
WITH settings_guard AS (
  SELECT json(
    CASE WHEN EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.rule_version'
        AND value GLOB '[1-9]*'
        AND value NOT GLOB '*[^0-9]*'
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.fs_exclude_contract_prefix'
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'metrics.calls_fallback_source'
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
    ON d.metric = 'connected_calls'
   AND d.source = a.source
   AND d.valid_from_month <= substr(a.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(a.occurred_date, 1, 7) < d.valid_to_month)
  WHERE a.member_id IS NOT NULL
    AND a.activity_type = 'call'
    AND a.direction = 'outbound'
    AND a.call_result = 'connected'
  GROUP BY a.occurred_date, a.member_id, d.metric
),
calls_counts AS (
  SELECT
    day AS day,
    member_id AS member_id,
    'calls' AS metric,
    calls AS n
  FROM ops_v_member_daily_calls_source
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
    AND NOT EXISTS (
      SELECT 1 FROM ops_deal_properties p
      WHERE p.deal_id = e.deal_id
        AND p.name = 'contract_type'
        AND replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '') <> ''
        AND substr(replace(p.value, ' ', ''), 1, length(replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '')))
            = replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '')
    )
  GROUP BY e.occurred_date, e.member_id, d.metric
),
counts AS (
  SELECT day, member_id, metric, n FROM activity_counts
  UNION ALL
  SELECT day, member_id, metric, n FROM calls_counts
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

-- ============================================================
-- ops_v_member_daily_meeting_levels（元: 0019_meeting_levels.sql）
-- ============================================================

DROP VIEW ops_v_member_daily_meeting_levels;

CREATE VIEW ops_v_member_daily_meeting_levels AS
WITH settings_guard AS (
  SELECT json(
    CASE WHEN EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.rule_version'
        AND value GLOB '[1-9]*'
        AND value NOT GLOB '*[^0-9]*'
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.fs_exclude_contract_prefix'
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'metrics.calls_fallback_source'
    ) THEN '1' ELSE 'ops_setting_invalid' END
  ) AS ok
),
event_counts AS (
  SELECT
    e.occurred_date AS day,
    e.member_id AS member_id,
    COUNT(*) AS meetings_held,
    COUNT(CASE WHEN e.decision_level IN ('decider', 'approver') THEN 1 END) AS decision_maker,
    COUNT(CASE WHEN e.decision_level = 'person' THEN 1 END) AS non_decision_maker,
    COUNT(CASE WHEN e.decision_level IS NULL THEN 1 END) AS unknown_level
  FROM ops_funnel_events e
  JOIN ops_metric_definitions d
    ON d.metric = 'meetings_held'
   AND d.source = e.source
   AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
  WHERE e.member_id IS NOT NULL
    AND e.event_type = 'meeting_held'
    AND (
      substr(e.source_event_key, 1, 8) <> 'derive:v'
      OR substr(
        e.source_event_key,
        1,
        length('derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':')
      ) = 'derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':'
    )
    AND NOT EXISTS (
      SELECT 1 FROM ops_deal_properties p
      WHERE p.deal_id = e.deal_id
        AND p.name = 'contract_type'
        AND replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '') <> ''
        AND substr(replace(p.value, ' ', ''), 1, length(replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '')))
            = replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '')
    )
  GROUP BY e.occurred_date, e.member_id
)
SELECT
  event_counts.day AS day,
  event_counts.member_id AS member_id,
  event_counts.meetings_held AS meetings_held,
  event_counts.decision_maker AS decision_maker,
  event_counts.non_decision_maker AS non_decision_maker,
  event_counts.unknown_level AS unknown_level
FROM event_counts, settings_guard
WHERE settings_guard.ok = '1';

-- ============================================================
-- ops_v_member_daily_yomi_levels（元: 0023_quality_breakdown.sql）
-- ============================================================

DROP VIEW ops_v_member_daily_yomi_levels;

CREATE VIEW ops_v_member_daily_yomi_levels AS
WITH settings_guard AS (
  SELECT json(
    CASE WHEN EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.rule_version'
        AND value GLOB '[1-9]*'
        AND value NOT GLOB '*[^0-9]*'
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.fs_exclude_contract_prefix'
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'metrics.calls_fallback_source'
    ) THEN '1' ELSE 'ops_setting_invalid' END
  ) AS ok
),
event_counts AS (
  SELECT
    e.occurred_date AS day,
    e.member_id AS member_id,
    COUNT(*) AS yomi,
    COUNT(CASE WHEN e.detail = 'A' THEN 1 END) AS yomi_a,
    COUNT(CASE WHEN e.detail = 'B' THEN 1 END) AS yomi_b,
    COUNT(CASE WHEN e.detail = 'C' THEN 1 END) AS yomi_c,
    COUNT(CASE WHEN e.detail = 'D' THEN 1 END) AS yomi_d,
    COUNT(CASE WHEN e.detail IS NULL OR e.detail NOT IN ('A', 'B', 'C', 'D') THEN 1 END) AS yomi_unknown,
    COUNT(CASE WHEN e.decision_level IN ('decider', 'approver') THEN 1 END) AS decision_maker
  FROM ops_funnel_events e
  JOIN ops_metric_definitions d
    ON d.metric = 'yomi'
   AND d.source = e.source
   AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
  WHERE e.member_id IS NOT NULL
    AND e.event_type = 'yomi'
    AND (
      substr(e.source_event_key, 1, 8) <> 'derive:v'
      OR substr(
        e.source_event_key,
        1,
        length('derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':')
      ) = 'derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':'
    )
    AND NOT EXISTS (
      SELECT 1 FROM ops_deal_properties p
      WHERE p.deal_id = e.deal_id
        AND p.name = 'contract_type'
        AND replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '') <> ''
        AND substr(replace(p.value, ' ', ''), 1, length(replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '')))
            = replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '')
    )
  GROUP BY e.occurred_date, e.member_id
)
SELECT
  event_counts.day AS day,
  event_counts.member_id AS member_id,
  event_counts.yomi AS yomi,
  event_counts.yomi_a AS yomi_a,
  event_counts.yomi_b AS yomi_b,
  event_counts.yomi_c AS yomi_c,
  event_counts.yomi_d AS yomi_d,
  event_counts.yomi_unknown AS yomi_unknown,
  event_counts.decision_maker AS decision_maker
FROM event_counts, settings_guard
WHERE settings_guard.ok = '1';

-- ============================================================
-- ops_v_member_daily_appointment_quality（元: 0023_quality_breakdown.sql）
-- ============================================================

DROP VIEW ops_v_member_daily_appointment_quality;

CREATE VIEW ops_v_member_daily_appointment_quality AS
WITH settings_guard AS (
  SELECT json(
    CASE WHEN EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.rule_version'
        AND value GLOB '[1-9]*'
        AND value NOT GLOB '*[^0-9]*'
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.fs_exclude_contract_prefix'
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'metrics.calls_fallback_source'
    ) THEN '1' ELSE 'ops_setting_invalid' END
  ) AS ok
),
events AS (
  SELECT
    e.occurred_date AS day,
    e.member_id AS member_id,
    (SELECT p.value FROM ops_deal_properties p
      WHERE p.deal_id = e.deal_id AND p.name = 'talk_apo_rank') AS rank_value,
    (SELECT p.value FROM ops_deal_properties p
      WHERE p.deal_id = e.deal_id AND p.name = 'apo_ai_grade') AS grade_value
  FROM ops_funnel_events e
  JOIN ops_metric_definitions d
    ON d.metric = 'appointments'
   AND d.source = e.source
   AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
  WHERE e.member_id IS NOT NULL
    AND e.event_type = 'appointment'
    AND (
      substr(e.source_event_key, 1, 8) <> 'derive:v'
      OR substr(
        e.source_event_key,
        1,
        length('derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':')
      ) = 'derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':'
    )
    AND NOT EXISTS (
      SELECT 1 FROM ops_deal_properties p
      WHERE p.deal_id = e.deal_id
        AND p.name = 'contract_type'
        AND replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '') <> ''
        AND substr(replace(p.value, ' ', ''), 1, length(replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '')))
            = replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'), ' ', '')
    )
),
event_counts AS (
  SELECT
    day,
    member_id,
    COUNT(*) AS appointments,
    COUNT(CASE WHEN rank_value = 'S' THEN 1 END) AS rank_s,
    COUNT(CASE WHEN rank_value = 'A' THEN 1 END) AS rank_a,
    COUNT(CASE WHEN rank_value = 'B' THEN 1 END) AS rank_b,
    COUNT(CASE WHEN rank_value = 'C' THEN 1 END) AS rank_c,
    COUNT(CASE WHEN rank_value = 'no_call' THEN 1 END) AS rank_no_call,
    COUNT(CASE WHEN rank_value = 'unavailable' THEN 1 END) AS rank_unavailable,
    COUNT(CASE WHEN rank_value IS NULL
                 OR rank_value NOT IN ('S', 'A', 'B', 'C', 'no_call', 'unavailable') THEN 1 END) AS rank_unknown,
    COUNT(CASE WHEN grade_value = 'attend' THEN 1 END) AS ai_attend,
    COUNT(CASE WHEN grade_value = 'normal' THEN 1 END) AS ai_normal,
    COUNT(CASE WHEN grade_value = 'warning' THEN 1 END) AS ai_warning,
    COUNT(CASE WHEN grade_value = 'no_transcript' THEN 1 END) AS ai_no_transcript,
    COUNT(CASE WHEN grade_value = 'judge_failed' THEN 1 END) AS ai_judge_failed,
    COUNT(CASE WHEN grade_value IS NULL
                 OR grade_value NOT IN ('attend', 'normal', 'warning', 'no_transcript', 'judge_failed') THEN 1 END) AS ai_unknown
  FROM events
  GROUP BY day, member_id
)
SELECT
  event_counts.day AS day,
  event_counts.member_id AS member_id,
  event_counts.appointments AS appointments,
  event_counts.rank_s AS rank_s,
  event_counts.rank_a AS rank_a,
  event_counts.rank_b AS rank_b,
  event_counts.rank_c AS rank_c,
  event_counts.rank_no_call AS rank_no_call,
  event_counts.rank_unavailable AS rank_unavailable,
  event_counts.rank_unknown AS rank_unknown,
  event_counts.ai_attend AS ai_attend,
  event_counts.ai_normal AS ai_normal,
  event_counts.ai_warning AS ai_warning,
  event_counts.ai_no_transcript AS ai_no_transcript,
  event_counts.ai_judge_failed AS ai_judge_failed,
  event_counts.ai_unknown AS ai_unknown
FROM event_counts, settings_guard
WHERE settings_guard.ok = '1';
