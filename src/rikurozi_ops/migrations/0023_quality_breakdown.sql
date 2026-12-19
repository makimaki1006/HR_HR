-- RL34: アポとヨミの質の内訳（ヨミの区分・アポのランク・アポの自動判定の区分）。
-- 仕様: docs/rikurozi_ops/tasks/RL34-apo-yomi-quality.md
-- 案（オーナー未合意）: 列の分け方・不明の数え方は設計役の案。
--
-- 既存のマイグレーションは書き換えず、ビューを 2 本足す。
--
-- 決まり: 業務日 day は日本時間の YYYY-MM-DD。

-- ============================================================
-- ビュー 1: 業務日 × メンバーのヨミの区分
-- ============================================================

-- ヨミが 1 件以上ある (業務日, メンバー) だけ。
-- - yomi: 0014 の ops_v_member_daily_metrics の event_counts で metric = 'yomi' に数えるものと
--   同じ条件（写した元は 0014_provisional_decisions.sql の event_counts。
--   `d.metric = 'yomi'` を JOIN に移し、`e.event_type = 'yomi'` を WHERE に移しただけで、
--   選ばれる出来事は同じ。0019 の ops_v_member_daily_meeting_levels と同じ写し方）。
-- - yomi_a・yomi_b・yomi_c・yomi_d: 出来事の detail（決まりの表 ops_stage_event_map の detail。
--   版 1 は D = 担当者、C = 決定者、B・A = 決裁者との合意）。
-- - yomi_unknown: detail が A〜D のどれでもない・空。
-- - decision_maker: decision_level が 'decider' か 'approver'（決定者以上。商談・接触と同じ分け方）。
-- - yomi = yomi_a + yomi_b + yomi_c + yomi_d + yomi_unknown。
-- 設定の行が無い・形が違うときは、0014・0019 のビューと同じく、ビューを読んだ時点でエラーにする
-- （settings_guard は 0014_provisional_decisions.sql のものをそのまま写した）。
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
        AND (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix') <> ''
        AND substr(p.value, 1, length((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')))
            = (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')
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
-- ビュー 2: 業務日 × メンバーのアポのランク・アポの自動判定の区分
-- ============================================================

-- アポが 1 件以上ある (業務日, メンバー) だけ。
-- - appointments: 0014 の event_counts で metric = 'appointments' に数えるものと同じ条件
--   （写し方はビュー 1 と同じ）。
-- - rank_*: 取引の項目 talk_apo_rank（HubSpot の取引の「アポのランク」）の **今の値**。
--   値 S・A・B・C・no_call（電話なし）・unavailable（取れない）。項目の行が無い・空・ほかの値は rank_unknown。
--   HubSpot はランクを取引ごとに最新のアポの分だけ持つので、同じ取引の前のアポにも今のランクが付く。
-- - ai_*: 取引の項目 apo_ai_grade（HubSpot の取引の「アポ判定 区分」）の今の値。
--   値 attend（同席推奨）・normal（通常）・warning（警告）・no_transcript（文字起こしなし）・
--   judge_failed（判定失敗）。項目の行が無い・空・ほかの値は ai_unknown。
-- - appointments = rank_* の和 = ai_* の和。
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
        AND (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix') <> ''
        AND substr(p.value, 1, length((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')))
            = (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')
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
