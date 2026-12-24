-- RL25: 商談の数を相手の役職で分けて出す（決裁者・決裁者以外・役職不明）。
-- 仕様: docs/rikurozi_ops/tasks/RL25-meeting-levels-and-notes.md
-- 決定: docs/architecture/rikurozi-ops-jan-mock-plan.md §5 の項目 21（2026-12-19 オーナー。仮決定）
--   「決裁者」に決定者商談と決裁者商談の両方を入れる（接触の「決定者以上」と同じ分け方）は
--   オーナー確認済み（2026-12-19、仮）。
--
-- 既存のマイグレーションは書き換えず、ビューを 1 本足す。
--
-- 決まり: 業務日 day は日本時間の YYYY-MM-DD。

-- ============================================================
-- ビュー: 業務日 × メンバーの商談の役職の内訳
-- ============================================================

-- 商談が 1 件以上ある (業務日, メンバー) だけ。
-- - meetings_held: 0014 の ops_v_member_daily_metrics の event_counts で metric = 'meetings_held' に
--   数えるものと同じ条件（下の event_counts。写した元は 0014_provisional_decisions.sql の
--   event_counts。`d.metric = 'meetings_held'` を JOIN に移し、`e.event_type = 'meeting_held'` を
--   WHERE に移しただけで、選ばれる出来事は同じ）。
-- - decision_maker: decision_level が 'decider' か 'approver'（接触の「決定者以上」と同じ分け方）。
-- - non_decision_maker: decision_level が 'person'。
-- - unknown_level: decision_level が NULL（役職不明。2026-12-19 仮決定で別に数える）。
-- - meetings_held = 3 つの和。
-- 設定 funnel.rule_version・funnel.fs_exclude_contract_prefix・metrics.calls_fallback_source の
-- 行が無い・形が違うときは、0014 のビューと同じく、ビューを読んだ時点でエラーにする
-- （SQLite のビューでは RAISE が使えないので json() に壊れた値を渡す。settings_guard は
--   0014_provisional_decisions.sql のものをそのまま写した）。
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
        AND (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix') <> ''
        AND substr(p.value, 1, length((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')))
            = (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')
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
