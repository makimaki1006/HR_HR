-- RL16: 取り込みの補い（許可リスト・定義の消えたステージ・CS の流れの除外・指標の名前）。
-- 仕様: docs/rikurozi_ops/tasks/RL16-ingest-gap-fixes.md
-- 決定: docs/architecture/rikurozi-ops-jan-mock-plan.md §3.2・§5 項目 11（2026-12-18 オーナー: おすすめどおり）
--
-- 既存のマイグレーションは書き換えず、ビューだけ作り直す。
-- 今の値（ops_deal_properties の contract_type）で外すので、契約種別が後から変わった取引は
-- 過去の日の数も変わる。
--
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ、業務日 *_date / day は日本時間の YYYY-MM-DD。

-- ============================================================
-- 設定（人ごとの数から外す取引の契約種別の頭）
-- ============================================================

-- 空なら何も外さない。行が無ければビューを読んだ時点でエラー（下の settings_guard）。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('funnel.fs_exclude_contract_prefix', 'CS-',
   '人ごとの数から外す取引の契約種別の頭。空なら外さない（2026-12-18 決定: CS の流れの取引は FS の数に含めない）');

-- ============================================================
-- 指標の名前（決定 §3.2）
-- ============================================================

-- calls は Zoom の発信全部、connected_calls は営業KPI の架電数（Zoom で録音が始まった発信）。
UPDATE ops_metrics SET label = '発信数' WHERE metric = 'calls';
UPDATE ops_metrics SET label = '架電数' WHERE metric = 'connected_calls';

-- ============================================================
-- ビュー: 業務日 × メンバー（0001_init.sql の作り直し）
-- ============================================================

-- ほかのビュー（ops_v_unit_daily_metrics など）は名前で参照しているので作り直さない。
DROP VIEW ops_v_member_daily_metrics;

-- 業務日 × メンバー（9 指標のどれかが 1 以上の日だけ）。
-- 日は暦から作らず、活動・出来事の業務日から作る。
-- 数える元（source）は ops_metric_definitions の、その業務日の月に有効な版から引く。
-- 出来事の版: 手で入れた出来事と、ops_settings の funnel.rule_version と同じ版で作った出来事だけを数える。
-- 設定 funnel.rule_version が無い・形が違う（1 以上の整数でない）ときと、
-- 設定 funnel.fs_exclude_contract_prefix の行が無いときは、黙って 0 行にせず、
-- ビューを読んだ時点でエラーにする（設計 §3.1「値が無い・形が違うときはエラーにする」）。
-- SQLite のビューでは RAISE が使えないので、json() に壊れた値を渡してエラーを起こす。
-- 出来事のうち、契約種別が設定の頭（funnel.fs_exclude_contract_prefix）で始まる取引のものは数えない
-- （CS の流れの取引。出来事そのものは消さない。設定の値が空なら何も外さない）。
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
    AND NOT EXISTS (
      SELECT 1 FROM ops_deal_properties p
      WHERE p.deal_id = e.deal_id
        AND p.name = 'contract_type'
        AND (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix') <> ''
        AND substr(p.value, 1, length((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')))
            = (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')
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
