-- RL18: 2026-12-19 の仮決定（発信数の補い・一斉の接触と付け替え・仮のチーム・書き出しの説明・週の prep_ready）。
-- 仕様: docs/rikurozi_ops/tasks/RL18-provisional-decisions.md
-- 決定: docs/architecture/rikurozi-ops-jan-mock-plan.md §5 項目 12〜18
--   （2026-12-19 オーナー:「いったんおすすめで。あとで振り返る」。項目 12〜16 は仮決定、
--     項目 14・15 のしきい値と項目 17・18 は設計役の案でオーナー未合意）
--
-- 既存のマイグレーションは書き換えず、設定の行・表・ビュー・トリガーを足す（ビューは 1 つ作り直す）。
-- 値は設定の行で持つ（コードに書かない）。行を変えれば戻せる。
--
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ、業務日 *_date / day は日本時間の YYYY-MM-DD。

-- ============================================================
-- 設定（[仮] の値は行で持ち、コードに書かない）
-- ============================================================

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('metrics.calls_fallback_source', 'hubspot',
   '[仮] Zoom のデータが無い日・人の発信数を、この元（ops_activities.source）の外向きの通話で補う。空なら補わない（2026-12-19 仮決定）'),
  ('funnel.bulk_contact_min_per_minute', '100',
   '[仮] 接触の項目（bpo_51）が true になった記録が、同じ 1 分（UTC の YYYY-MM-DDTHH:MM）に、この件数以上あれば一斉の更新とみなし、その 1 分の記録からは接触を作らない。0 なら外さない（2026-12-19 仮決定）'),
  ('list_batch.max_deals', '2000',
   '[仮] 1 回の付け替え（業務日 × 人 × リスト）の取引がこの件数より多ければ、配布の回にしない（一斉の付け替えとみなす）。0 なら上限なし（2026-12-19 仮決定。値は設計役の案）');

-- ============================================================
-- 表: 配布の回にできなかったまとまり（一斉の付け替え）
-- ============================================================

-- list_key は、既にあるリストは ops_lists.list_key、まだ無いリストは {source}:{key}（RL08 の ListRef::New と同じ形）。
CREATE TABLE ops_list_batch_skips (
  day TEXT NOT NULL,
  member_id TEXT NOT NULL REFERENCES ops_members (member_id),
  list_key TEXT NOT NULL,
  deals INTEGER NOT NULL CHECK (deals >= 1),
  reason TEXT NOT NULL CHECK (reason IN ('too_many')),
  detected_at TEXT NOT NULL,
  PRIMARY KEY (day, member_id, list_key)
) STRICT;

-- ============================================================
-- ビュー: 発信数の出どころ（Zoom / 補った元）
-- ============================================================

-- 業務日 × メンバー。担当の分かる外向きの通話が 1 本以上ある (業務日, メンバー) だけ。
-- - calls_zoom: その日・その人の外向きの通話のうち、source が ops_metric_definitions の calls の
--               その月の版の source（今は zoom_phone）のものの数。
-- - calls_fallback: 同じく、source が設定 metrics.calls_fallback_source の値のもの（設定が空なら 0）。
-- - calls_source: 次のどちらかなら 'fallback'、それ以外は 'zoom'。
--   - 設定が空でなく、その日にだれの calls_zoom の元の外向きの通話も 1 本も無い（Zoom のデータが無い日。
--     「だれの」には担当の分からない通話も含める）。
--   - 設定が空でなく、その人に ops_member_identities の source = 'zoom_phone_user' の行が 1 つも無い。
-- - calls: calls_source = 'zoom' なら calls_zoom、'fallback' なら calls_fallback。
-- 設定 metrics.calls_fallback_source の行が無いときは、ほかのビューと同じく settings_guard で
-- 読んだ時点でエラーにする（SQLite のビューでは RAISE が使えないので json() に壊れた値を渡す）。
CREATE VIEW ops_v_member_daily_calls_source AS
WITH settings_guard AS (
  SELECT json(
    CASE WHEN EXISTS (
      SELECT 1 FROM ops_settings
      WHERE key = 'metrics.calls_fallback_source'
    ) THEN '1' ELSE 'ops_setting_invalid' END
  ) AS ok
),
fallback AS (
  SELECT COALESCE(
    (SELECT value FROM ops_settings WHERE key = 'metrics.calls_fallback_source'),
    ''
  ) AS source
),
member_calls AS (
  SELECT
    a.occurred_date AS day,
    a.member_id AS member_id,
    COALESCE(SUM(CASE WHEN a.source = d.source THEN 1 ELSE 0 END), 0) AS calls_zoom,
    COALESCE(SUM(CASE WHEN f.source <> '' AND a.source = f.source THEN 1 ELSE 0 END), 0) AS calls_fallback
  FROM ops_activities a
  LEFT JOIN ops_metric_definitions d
    ON d.metric = 'calls'
   AND d.valid_from_month <= substr(a.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(a.occurred_date, 1, 7) < d.valid_to_month)
  CROSS JOIN fallback f
  WHERE a.member_id IS NOT NULL
    AND a.activity_type = 'call'
    AND a.direction = 'outbound'
  GROUP BY a.occurred_date, a.member_id
),
-- Zoom のデータがある日（担当が分からない通話も含む）。
zoom_days AS (
  SELECT DISTINCT a.occurred_date AS day
  FROM ops_activities a
  JOIN ops_metric_definitions d
    ON d.metric = 'calls'
   AND d.source = a.source
   AND d.valid_from_month <= substr(a.occurred_date, 1, 7)
   AND (d.valid_to_month IS NULL OR substr(a.occurred_date, 1, 7) < d.valid_to_month)
  WHERE a.activity_type = 'call'
    AND a.direction = 'outbound'
),
classified AS (
  SELECT
    m.day AS day,
    m.member_id AS member_id,
    m.calls_zoom AS calls_zoom,
    m.calls_fallback AS calls_fallback,
    CASE
      WHEN f.source <> ''
        AND (
          z.day IS NULL
          OR NOT EXISTS (
            SELECT 1 FROM ops_member_identities i
            WHERE i.source = 'zoom_phone_user'
              AND i.member_id = m.member_id
          )
        )
      THEN 'fallback'
      ELSE 'zoom'
    END AS calls_source
  FROM member_calls m
  CROSS JOIN fallback f
  LEFT JOIN zoom_days z ON z.day = m.day
)
SELECT
  c.day AS day,
  c.member_id AS member_id,
  c.calls_zoom AS calls_zoom,
  c.calls_fallback AS calls_fallback,
  c.calls_source AS calls_source,
  CASE WHEN c.calls_source = 'fallback' THEN c.calls_fallback ELSE c.calls_zoom END AS calls
FROM classified c, settings_guard
WHERE settings_guard.ok = '1';

-- ============================================================
-- ビュー: 業務日 × メンバー（0012_ingest_gap_fixes.sql の作り直し）
-- ============================================================

-- ほかのビュー（ops_v_unit_daily_metrics など）は名前で参照しているので作り直さない。
-- 変える所は 1 か所: activity_counts の calls の数を ops_v_member_daily_calls_source.calls から取る
-- （connected_calls は今のまま Zoom だけ。HubSpot の通話には録音が始まったかの値が無いので補わない）。
-- 列・並びは変えない。settings_guard に metrics.calls_fallback_source の行があることを足す。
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
        AND (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix') <> ''
        AND substr(p.value, 1, length((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')))
            = (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')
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
-- 指標の数え方の説明（note は書き換えてよい列。版の作り直しはしない）
-- ============================================================

UPDATE ops_metric_definitions
   SET note = 'Zoom Phone の外向きの発信の数。Zoom のデータが無い日と、Zoom の対応が無い人は、HubSpot の外向きの通話の数で補う（2026-12-19 仮決定）。どちらから出したかは calls_source.csv'
 WHERE metric = 'calls' AND valid_to_month IS NULL;

UPDATE ops_metric_definitions
   SET note = 'Zoom Phone で録音が始まった発信の数（営業KPI の架電数と同じ）。HubSpot の通話では補わない'
 WHERE metric = 'connected_calls' AND valid_to_month IS NULL;

UPDATE ops_metric_definitions
   SET note = '担当者と話せた取引の数（ステージと接触の項目から）。接触の項目が 1 分に設定の件数以上まとめて付いた分は数えない（2026-12-19 仮決定）'
 WHERE metric = 'contacts' AND valid_to_month IS NULL;

UPDATE ops_metric_definitions
   SET note = '取引がアポのステージに入った日ごとに 1 件（同じ日に何度入っても 1 件。再アポ・再商談も入る）。トークの振り返りのアポ数と同じ数え方。HubSpot の取引の「ステージに入った日」は最後に入った日だけなので、HubSpot の一覧やレポートで数えた数より多くなることがある'
 WHERE metric = 'appointments' AND valid_to_month IS NULL;

-- ============================================================
-- トリガー: 週ごとの段階に prep_ready の自動の済みを付けない
-- ============================================================

-- 週の段階（weekly_review・application_follow）は人が付けて済みにする。
-- 準備（ops_cs_prep_items）は案件か MTG に付くもので、週に結び付ける列が無いため。
CREATE TRIGGER ops_cs_step_defs_no_week_prep_ready_ins
BEFORE INSERT ON ops_cs_step_defs
WHEN NEW.scope = 'week' AND NEW.auto = 'prep_ready'
BEGIN
  SELECT RAISE(ABORT, 'ops_cs_step_week_prep_ready');
END;

CREATE TRIGGER ops_cs_step_defs_no_week_prep_ready_upd
BEFORE UPDATE ON ops_cs_step_defs
WHEN NEW.scope = 'week' AND NEW.auto = 'prep_ready'
BEGIN
  SELECT RAISE(ABORT, 'ops_cs_step_week_prep_ready');
END;
