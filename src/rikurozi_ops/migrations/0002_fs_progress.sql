-- RL02: FS の予実・営業日進捗・リストの消化（配布の回）のためのビュー 7 本と設定 1 行。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.1・§3.3・§4。
-- 決まり: 業務日 *_date / day は日本時間の YYYY-MM-DD、月 month は YYYY-MM、真偽は INTEGER 0/1。
-- 既存マイグレーション（0001_init.sql）は書き換えない。直すときは新しい番号のファイルを足す。

-- ============================================================
-- 設定（設計 §3.1 ops_settings。[仮] の値は行で持ち、コードに書かない）
-- ============================================================

-- 回の結果（アポ・商談・成約）を見る日数。手で変えた値は後のマイグレーションで上書きしない。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('list_batch.outcome_days', '120', '[仮] 回の結果を見る日数');

-- ============================================================
-- 営業日進捗（設計 §4）
-- ============================================================

-- 暦の各日。business_day_seq はその月の 1 日からその日までの営業日の数
-- （休日は直前の営業日と同じ数。月初の休日は 0）。
-- calendar_complete は、その月の暦の行数がその月の日数と同じなら 1、足りなければ 0（暦の欠け）。
-- 日数は date() で月末を引いて求める（うるう年も対応）。
CREATE VIEW ops_v_business_day_progress AS
SELECT
  c.day AS day,
  c.month AS month,
  c.is_business_day AS is_business_day,
  (
    SELECT COUNT(*)
    FROM ops_calendar_days d
    WHERE d.month = c.month
      AND d.is_business_day = 1
      AND d.day <= c.day
  ) AS business_day_seq,
  (
    SELECT COUNT(*)
    FROM ops_calendar_days d
    WHERE d.month = c.month
      AND d.is_business_day = 1
  ) AS business_days_in_month,
  CASE
    WHEN (
      SELECT COUNT(*)
      FROM ops_calendar_days d
      WHERE d.month = c.month
    ) = CAST(strftime('%d', date(c.month || '-01', '+1 month', '-1 day')) AS INTEGER)
    THEN 1
    ELSE 0
  END AS calendar_complete
FROM ops_calendar_days c;

-- ============================================================
-- 月次の予実（設計 §4）
-- ============================================================

-- 業務日 × メンバー × 指標の月初からの累積と、その月の目標。
-- 行は暦の各日 × (member_id, metric)。
-- (member_id, metric) は「その月に実績が 1 以上ある日がある」か「その月の目標がある（scope_type member）」組。
-- 指標は RL01 の 9 つ（縦持ち。metric は ops_metrics.metric の名前）。
-- 日次のビューは暦から日を作らないので、暦に無い日の実績も累積には入る（行は暦のある日だけ）。
CREATE VIEW ops_v_member_monthly_progress AS
WITH daily_long AS (
  SELECT
    d.day AS day,
    d.member_id AS member_id,
    m.metric AS metric,
    CASE m.metric
      WHEN 'calls' THEN d.calls
      WHEN 'connected_calls' THEN d.connected_calls
      WHEN 'contacts' THEN d.contacts
      WHEN 'decision_maker_contacts' THEN d.decision_maker_contacts
      WHEN 'appointments' THEN d.appointments
      WHEN 'meetings_held' THEN d.meetings_held
      WHEN 'yomi' THEN d.yomi
      WHEN 'won' THEN d.won
      WHEN 'lost' THEN d.lost
    END AS value
  FROM ops_v_member_daily_metrics d
  CROSS JOIN ops_metrics m
),
pairs AS (
  SELECT DISTINCT substr(day, 1, 7) AS month, member_id AS scope_id, metric AS metric
  FROM daily_long
  WHERE value >= 1
  UNION
  SELECT month, scope_id, metric
  FROM ops_monthly_targets
  WHERE scope_type = 'member'
)
SELECT
  c.day AS day,
  c.month AS month,
  p.scope_id AS member_id,
  p.metric AS metric,
  COALESCE((
    SELECT SUM(l.value)
    FROM daily_long l
    WHERE l.member_id = p.scope_id
      AND l.metric = p.metric
      AND l.day >= c.month || '-01'
      AND l.day <= c.day
  ), 0) AS actual,
  (
    SELECT t.target_value
    FROM ops_monthly_targets t
    WHERE t.month = c.month
      AND t.scope_type = 'member'
      AND t.scope_id = p.scope_id
      AND t.metric = p.metric
  ) AS target
FROM ops_calendar_days c
JOIN pairs p ON p.month = c.month;

-- 業務日 × ユニット × 指標。ops_v_unit_daily_metrics（出来事の日の所属で合計済み）と
-- scope_type unit の目標から、同じ考え方で作る。
CREATE VIEW ops_v_unit_monthly_progress AS
WITH daily_long AS (
  SELECT
    d.day AS day,
    d.unit_id AS unit_id,
    m.metric AS metric,
    CASE m.metric
      WHEN 'calls' THEN d.calls
      WHEN 'connected_calls' THEN d.connected_calls
      WHEN 'contacts' THEN d.contacts
      WHEN 'decision_maker_contacts' THEN d.decision_maker_contacts
      WHEN 'appointments' THEN d.appointments
      WHEN 'meetings_held' THEN d.meetings_held
      WHEN 'yomi' THEN d.yomi
      WHEN 'won' THEN d.won
      WHEN 'lost' THEN d.lost
    END AS value
  FROM ops_v_unit_daily_metrics d
  CROSS JOIN ops_metrics m
),
pairs AS (
  SELECT DISTINCT substr(day, 1, 7) AS month, unit_id AS scope_id, metric AS metric
  FROM daily_long
  WHERE value >= 1
  UNION
  SELECT month, scope_id, metric
  FROM ops_monthly_targets
  WHERE scope_type = 'unit'
)
SELECT
  c.day AS day,
  c.month AS month,
  p.scope_id AS unit_id,
  p.metric AS metric,
  COALESCE((
    SELECT SUM(l.value)
    FROM daily_long l
    WHERE l.unit_id = p.scope_id
      AND l.metric = p.metric
      AND l.day >= c.month || '-01'
      AND l.day <= c.day
  ), 0) AS actual,
  (
    SELECT t.target_value
    FROM ops_monthly_targets t
    WHERE t.month = c.month
      AND t.scope_type = 'unit'
      AND t.scope_id = p.scope_id
      AND t.metric = p.metric
  ) AS target
FROM ops_calendar_days c
JOIN pairs p ON p.month = c.month;

-- 業務日 × 部門 × 指標。ops_v_member_daily_metrics を部門で合計したものと、scope_type department の目標から。
-- 部門は その日の所属ユニットの部門（ops_units.department）。所属が無い日はメンバーの department。
-- 部門をまたぐ異動でも、出来事の日の部門に入る。
CREATE VIEW ops_v_department_monthly_progress AS
WITH daily AS (
  SELECT
    d.day AS day,
    COALESCE(u.department, mb.department) AS department,
    d.calls AS calls,
    d.connected_calls AS connected_calls,
    d.contacts AS contacts,
    d.decision_maker_contacts AS decision_maker_contacts,
    d.appointments AS appointments,
    d.meetings_held AS meetings_held,
    d.yomi AS yomi,
    d.won AS won,
    d.lost AS lost
  FROM ops_v_member_daily_metrics d
  LEFT JOIN ops_units u ON u.unit_id = d.unit_id
  LEFT JOIN ops_members mb ON mb.member_id = d.member_id
),
daily_long AS (
  SELECT
    dd.day AS day,
    dd.department AS department,
    m.metric AS metric,
    CASE m.metric
      WHEN 'calls' THEN dd.calls
      WHEN 'connected_calls' THEN dd.connected_calls
      WHEN 'contacts' THEN dd.contacts
      WHEN 'decision_maker_contacts' THEN dd.decision_maker_contacts
      WHEN 'appointments' THEN dd.appointments
      WHEN 'meetings_held' THEN dd.meetings_held
      WHEN 'yomi' THEN dd.yomi
      WHEN 'won' THEN dd.won
      WHEN 'lost' THEN dd.lost
    END AS value
  FROM daily dd
  CROSS JOIN ops_metrics m
),
pairs AS (
  SELECT DISTINCT substr(day, 1, 7) AS month, department AS scope_id, metric AS metric
  FROM daily_long
  WHERE value >= 1
  UNION
  SELECT month, scope_id, metric
  FROM ops_monthly_targets
  WHERE scope_type = 'department'
)
SELECT
  c.day AS day,
  c.month AS month,
  p.scope_id AS department,
  p.metric AS metric,
  COALESCE((
    SELECT SUM(l.value)
    FROM daily_long l
    WHERE l.department = p.scope_id
      AND l.metric = p.metric
      AND l.day >= c.month || '-01'
      AND l.day <= c.day
  ), 0) AS actual,
  (
    SELECT t.target_value
    FROM ops_monthly_targets t
    WHERE t.month = c.month
      AND t.scope_type = 'department'
      AND t.scope_id = p.scope_id
      AND t.metric = p.metric
  ) AS target
FROM ops_calendar_days c
JOIN pairs p ON p.month = c.month;

-- ============================================================
-- 暦・所属の欠け（設計 §4）
-- ============================================================

-- 実績がある月のうち、暦の行の数がその月の日数より少ない月。
-- 月次の進捗は暦から行を作るので、ここに出る月は進捗が出ない・欠ける。
CREATE VIEW ops_v_month_gaps AS
WITH months AS (
  SELECT DISTINCT substr(day, 1, 7) AS month
  FROM ops_v_member_daily_metrics
)
SELECT
  m.month AS month,
  (
    SELECT COUNT(*)
    FROM ops_calendar_days c
    WHERE c.month = m.month
  ) AS calendar_days,
  CAST(strftime('%d', date(m.month || '-01', '+1 month', '-1 day')) AS INTEGER) AS days_in_month
FROM months m
WHERE (
  SELECT COUNT(*)
  FROM ops_calendar_days c
  WHERE c.month = m.month
) < CAST(strftime('%d', date(m.month || '-01', '+1 month', '-1 day')) AS INTEGER);

-- 所属ユニットが決まらない日の実績（ユニットの合計と個人の合計の差の中身）。縦持ちで、1 以上だけ。
CREATE VIEW ops_v_unit_unresolved_metrics AS
WITH daily_long AS (
  SELECT
    d.day AS day,
    d.member_id AS member_id,
    m.metric AS metric,
    CASE m.metric
      WHEN 'calls' THEN d.calls
      WHEN 'connected_calls' THEN d.connected_calls
      WHEN 'contacts' THEN d.contacts
      WHEN 'decision_maker_contacts' THEN d.decision_maker_contacts
      WHEN 'appointments' THEN d.appointments
      WHEN 'meetings_held' THEN d.meetings_held
      WHEN 'yomi' THEN d.yomi
      WHEN 'won' THEN d.won
      WHEN 'lost' THEN d.lost
    END AS value
  FROM ops_v_member_daily_metrics d
  CROSS JOIN ops_metrics m
  WHERE d.unit_id IS NULL
)
SELECT
  day AS day,
  member_id AS member_id,
  metric AS metric,
  value AS value
FROM daily_long
WHERE value >= 1;

-- ============================================================
-- 配布の回の結果（設計 §3.3・§4）
-- ============================================================

-- 配布の回 × 取引。
-- first_call_date: その回の期間（distributed_on 以上、closes_on があればそれより前）の、
--                  その取引への最初の架電の業務日。
-- appointment_date / meeting_held_date / won_date: その取引の出来事のうち、次の両方に当たる
--                  最も早いものの業務日（無ければ NULL）。
--   - その出来事の日以前に配られた回のうち最も新しい回がこの回である
--     （同じ取引が何回配られても、1 つの出来事は 1 つの回にだけ付く。同じ日に 2 つの回があれば batch_id の大きい方）。
--   - 出来事の日が distributed_on から list_batch.outcome_days 日以内（ちょうどその日数目は入る）。
-- 出来事は RL01 のビューと同じく、集計に使う版（funnel.rule_version）のものだけ。
-- さらに RL01 のビューと同じく、指標の定義（ops_metric_definitions の source と、その出来事の月に有効な版）
-- にも合うものだけにする。回の結果と月次の予実が、同じ出来事の集合から作られるようにするため。
-- 設定が壊れているときは、RL01 のビューと同じく黙って 0 行にせず、読んだ時点でエラーにする。
--
-- 架電と取引（このタスクのビューと Rust の関数で共通）:
--   - 架電は外向きの call で、source はその架電の月に有効な calls の版のもの（RL01 のビューと同じ引き方）。
--   - 架電 1 本の取引は、次の順で最初に当たったもので決める（架電 1 本は取引 1 つにだけ付く）:
--     1. 架電そのものの deal_id（deal_via = 'direct'）
--     2. ops_call_matches で対応した HubSpot の通話の deal_id（その通話の deal_via = 'direct'）
--     3. 架電そのものの deal_id（deal_via = 'contact'）
--     4. 対応した HubSpot の通話の deal_id（その通話の deal_via = 'contact'）
--     5. どれも無ければ取引なし
--   - コンタクト経由（deal_via = 'contact'）の取引も消化と最初の架電に入れる（2026-12-18 の決定。RL02a）。
CREATE VIEW ops_v_batch_outcomes AS
WITH settings_guard AS (
  SELECT json(
    CASE
      WHEN EXISTS (
        SELECT 1 FROM ops_settings
        WHERE key = 'funnel.rule_version'
          AND value GLOB '[1-9]*'
          AND value NOT GLOB '*[^0-9]*'
      )
      AND EXISTS (
        SELECT 1 FROM ops_settings
        WHERE key = 'list_batch.outcome_days'
          AND value GLOB '[0-9]*'
          AND value NOT GLOB '*[^0-9]*'
      )
      THEN '1'
      ELSE 'ops_setting_invalid'
    END
  ) AS ok
),
calls AS (
  SELECT
    a.activity_id AS activity_id,
    a.occurred_date AS day,
    a.deal_id AS own_deal_id,
    a.deal_via AS own_deal_via,
    h.deal_id AS matched_deal_id,
    h.deal_via AS matched_deal_via
  FROM ops_activities a
  JOIN ops_metric_definitions d
    ON d.metric = 'calls'
   AND d.source = a.source
   AND d.valid_from_month <= substr(a.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(a.occurred_date, 1, 7) < d.valid_to_month)
  LEFT JOIN ops_call_matches m ON m.zoom_activity_id = a.activity_id
  LEFT JOIN ops_activities h ON h.activity_id = m.hubspot_activity_id
  WHERE a.activity_type = 'call'
    AND a.direction = 'outbound'
),
call_deals AS (
  SELECT
    activity_id AS activity_id,
    day AS day,
    CASE
      WHEN own_deal_id IS NOT NULL AND own_deal_via = 'direct' THEN own_deal_id
      WHEN matched_deal_id IS NOT NULL AND matched_deal_via = 'direct' THEN matched_deal_id
      WHEN own_deal_id IS NOT NULL AND own_deal_via = 'contact' THEN own_deal_id
      WHEN matched_deal_id IS NOT NULL AND matched_deal_via = 'contact' THEN matched_deal_id
      ELSE NULL
    END AS deal_id
  FROM calls
),
events AS (
  SELECT
    e.deal_id AS deal_id,
    e.event_type AS event_type,
    e.occurred_date AS day
  FROM ops_funnel_events e
  JOIN ops_metric_definitions d
    ON d.source = e.source
   AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
   AND (
     (d.metric = 'appointments' AND e.event_type = 'appointment')
     OR (d.metric = 'meetings_held' AND e.event_type = 'meeting_held')
     OR (d.metric = 'won' AND e.event_type = 'won')
   )
  WHERE (
    substr(e.source_event_key, 1, 8) <> 'derive:v'
    OR substr(
      e.source_event_key,
      1,
      length('derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':')
    ) = 'derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':'
  )
),
first_calls AS (
  SELECT
    bd.batch_id AS batch_id,
    bd.deal_id AS deal_id,
    MIN(cd.day) AS first_call_date
  FROM ops_list_batch_deals bd
  JOIN ops_list_batches b ON b.batch_id = bd.batch_id
  JOIN call_deals cd
    ON cd.deal_id = bd.deal_id
   AND cd.day >= b.distributed_on
   AND (b.closes_on IS NULL OR cd.day < b.closes_on)
  GROUP BY bd.batch_id, bd.deal_id
),
attributed AS (
  SELECT
    bd.batch_id AS batch_id,
    bd.deal_id AS deal_id,
    ev.event_type AS event_type,
    MIN(ev.day) AS day
  FROM ops_list_batch_deals bd
  JOIN ops_list_batches b ON b.batch_id = bd.batch_id
  JOIN events ev ON ev.deal_id = bd.deal_id
  WHERE bd.batch_id = (
    SELECT bd2.batch_id
    FROM ops_list_batch_deals bd2
    JOIN ops_list_batches b2 ON b2.batch_id = bd2.batch_id
    WHERE bd2.deal_id = bd.deal_id
      AND b2.distributed_on <= ev.day
    ORDER BY b2.distributed_on DESC, b2.batch_id DESC
    LIMIT 1
  )
    AND ev.day <= date(
      b.distributed_on,
      '+' || CAST((SELECT value FROM ops_settings WHERE key = 'list_batch.outcome_days') AS INTEGER) || ' days'
    )
  GROUP BY bd.batch_id, bd.deal_id, ev.event_type
)
SELECT
  bd.batch_id AS batch_id,
  bd.deal_id AS deal_id,
  bd.member_id AS member_id,
  fc.first_call_date AS first_call_date,
  (
    SELECT a.day
    FROM attributed a
    WHERE a.batch_id = bd.batch_id
      AND a.deal_id = bd.deal_id
      AND a.event_type = 'appointment'
  ) AS appointment_date,
  (
    SELECT a.day
    FROM attributed a
    WHERE a.batch_id = bd.batch_id
      AND a.deal_id = bd.deal_id
      AND a.event_type = 'meeting_held'
  ) AS meeting_held_date,
  (
    SELECT a.day
    FROM attributed a
    WHERE a.batch_id = bd.batch_id
      AND a.deal_id = bd.deal_id
      AND a.event_type = 'won'
  ) AS won_date
FROM ops_list_batch_deals bd
LEFT JOIN first_calls fc
  ON fc.batch_id = bd.batch_id
 AND fc.deal_id = bd.deal_id,
settings_guard
WHERE settings_guard.ok = '1';
