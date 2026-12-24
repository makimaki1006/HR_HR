-- RL39: 商談・成約の数え方を営業KPI にそろえる（再商談・直接作った取引・継続と再契約）。
-- 仕様: docs/rikurozi_ops/tasks/RL39-meeting-won-counting.md
-- 決定: 2026-12-21 オーナー決定（11 月の突き合わせのあとの 3 つを「全部おすすめどおり」）。
--       docs/architecture/rikurozi-ops-jan-mock-plan.md §5 の項目 43〜45。
--       「入った」を段の外からの移りに限ること・作成時の記録の見分け方・設定の名前と値・
--       別に出すファイルの形は設計役の案（オーナー未合意）。
--
-- 既存のマイグレーションは書き換えない。決まりの表（ops_stage_event_map）の行と版も変えない。
-- 仕組みは消さず、設定の行で切り替える（行を変えれば今までの作りに戻る）。
-- 出来事の数え方（1・2）は derive-events が設定を読んで決める。derive-events を流し直すまで、
-- 出来事は前の数え方のまま。

-- 1. 商談の数え方。entry_month は商談の段の外から入った記録だけ・同じ取引の同じ月は 1 件。
--    rule は決まりの表の once_per のまま（版 1 は 1 取引 1 件。RL04 の作り）。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('funnel.meeting_held_count', 'entry_month',
   '[仮] 商談の数え方。entry_month は商談の段の外から入った記録だけを数え、同じ取引の同じ月（日本時間）は 1 件（再商談を数える）。rule は決まりの表の once_per のまま（1 取引 1 件）。2026-12-21 オーナー決定（再商談を数える）。段の外からに限ることと設定の名前は設計役の案');

-- 2. 作成時の記録（取引の最初の記録で、作成時刻から 60 秒以内）から作らない出来事の種類。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('funnel.skip_created_stage', 'meeting_held,won',
   '[仮] 取引を作ったときの最初の段（作成時刻から 60 秒以内の最初の記録）から作らない出来事の種類（カンマ区切り。空なら外さない）。2026-12-21 オーナー決定（ヨミや受注の段で直接作った取引は商談に数えない）。成約にも当てることと設定の名前は設計役の案');

-- 3. FS の成約から外して別に出す契約種別（半角の空白を除いて、どれかと完全に同じか）。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('funnel.fs_renewal_contract_types', '継続契約,再契約',
   '[仮] FS の成約から外し、won_renewal.csv に別に出す契約種別（カンマ区切り。取引の値と設定の値の両方から半角の空白を除いて、どれかと完全に同じなら外す。空なら外さない）。2026-12-21 オーナー決定。設定の名前と比べ方は設計役の案');

-- ============================================================
-- 4. ops_v_member_daily_metrics（元: 0026_fs_exclude_ignore_spaces.sql）
--    成約から継続契約・再契約を外し、設定の確かめに 3 の行を足した。ほかは 0026 のまま。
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
    ) AND EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'funnel.fs_renewal_contract_types'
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
      OR (
        d.metric = 'won'
        AND e.event_type = 'won'
        -- RL39: 継続契約・再契約（funnel.fs_renewal_contract_types）の成約は数えない。
        AND NOT EXISTS (
          SELECT 1 FROM ops_deal_properties r
          WHERE r.deal_id = e.deal_id
            AND r.name = 'contract_type'
            AND replace(COALESCE(r.value, ''), ' ', '') <> ''
            AND instr(
              ',' || replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_renewal_contract_types'), ' ', '') || ',',
              ',' || replace(r.value, ' ', '') || ','
            ) > 0
        )
      )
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
-- 5. ops_v_member_daily_won_renewals（新規）
--    4 で外した継続契約・再契約の成約を、人 × 業務日で数える。
--    版・指標の定義・funnel.fs_exclude_contract_prefix で外す取引は 4 の成約と同じ。
--    member_id が NULL の出来事は入れない。設定が壊れているときは読んだ時点でエラー。
-- ============================================================

CREATE VIEW ops_v_member_daily_won_renewals AS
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
      WHERE key = 'funnel.fs_renewal_contract_types'
    ) THEN '1' ELSE 'ops_setting_invalid' END
  ) AS ok
),
event_counts AS (
  SELECT
    e.occurred_date AS day,
    e.member_id AS member_id,
    COUNT(*) AS won_renewal
  FROM ops_funnel_events e
  JOIN ops_metric_definitions d
    ON d.metric = 'won'
   AND d.source = e.source
   AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
  WHERE e.member_id IS NOT NULL
    AND e.event_type = 'won'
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
    AND EXISTS (
      SELECT 1 FROM ops_deal_properties r
      WHERE r.deal_id = e.deal_id
        AND r.name = 'contract_type'
        AND replace(COALESCE(r.value, ''), ' ', '') <> ''
        AND instr(
          ',' || replace((SELECT value FROM ops_settings WHERE key = 'funnel.fs_renewal_contract_types'), ' ', '') || ',',
          ',' || replace(r.value, ' ', '') || ','
        ) > 0
    )
  GROUP BY e.occurred_date, e.member_id
)
SELECT
  event_counts.day AS day,
  event_counts.member_id AS member_id,
  event_counts.won_renewal AS won_renewal
FROM event_counts, settings_guard
WHERE settings_guard.ok = '1';

-- ============================================================
-- 6. 商談と成約の説明（metrics.csv の note。今の版の行に 1 文ずつ足す）
-- ============================================================

UPDATE ops_metric_definitions
   SET note = COALESCE(note || '。', '') || '商談の段の外から入った記録を数える。同じ取引は同じ月に 1 件、別の月に入り直せば別に数える（再商談）。ヨミ・受注の段で作った取引や、商談のあとの段の進みは数えない（2026-12-21 オーナー決定）'
 WHERE metric = 'meetings_held' AND valid_to_month IS NULL;

UPDATE ops_metric_definitions
   SET note = COALESCE(note || '。', '') || '契約種別が継続契約・再契約の取引は数えず、won_renewal.csv に別に出す。受注の段で作った取引は数えない（2026-12-21 オーナー決定）'
 WHERE metric = 'won' AND valid_to_month IS NULL;
