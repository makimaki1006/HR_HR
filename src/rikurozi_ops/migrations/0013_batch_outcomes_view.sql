-- RL17: 本物のデータで通したときに止まった所の直し（配布の回の結果のビューを作り直す）。
-- 仕様: docs/rikurozi_ops/tasks/RL17-jan-run-fixes.md
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.3・§4
--
-- 既存のマイグレーションは書き換えず、ビューだけ作り直す。
-- 列・行・値（数え方）は 0002_fs_progress.sql の ops_v_batch_outcomes と同じ。
-- 変えるのは読み方だけ: `WHERE batch_id = ?` で読んだときに、その回の取引と、
-- その取引に付く通話・出来事だけを読む（全部の回 × 全部の通話を作ってから絞らない）。
-- settings_guard（設定が壊れていればエラーにする）は今と同じ。
--
-- 決まり: 業務日 *_date / day は日本時間の YYYY-MM-DD。

-- ============================================================
-- 索引（attributed の相関サブクエリ bd2 が deal_id で引くため）
-- ============================================================

-- 出来事 1 件ごとに「その取引が入っている回」を引く。主キーは (batch_id, deal_id) なので、
-- deal_id からは引けず、毎回表を全部読んでいた（EXPLAIN QUERY PLAN で `SCAN bd2`）。
CREATE INDEX ops_list_batch_deals_deal_batch ON ops_list_batch_deals (deal_id, batch_id);

-- ============================================================
-- ビュー: 配布の回 × 取引（0002_fs_progress.sql の作り直し）
-- ============================================================

DROP VIEW ops_v_batch_outcomes;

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
--
-- 読み方（RL17 で変えた所）:
--   - 最初の架電は、その回・その取引の行ごとに候補の通話だけを読んで MIN(day) を取る。
--     候補は「架電そのものがこの取引に付いている」（ops_activities_deal の索引で引く）と、
--     「照合した HubSpot の通話がこの取引に付いている」（HubSpot の通話から ops_call_matches の
--     UNIQUE の索引で Zoom の通話へ戻す）の 2 つ。どちらの候補も、上の順で決まる取引が
--     この取引のときだけ数える（候補に当たっただけで数えない。1 本の通話を 2 つの取引に数えない）。
--   - 出来事 likewise、その回・その取引の行ごとに、その取引の出来事だけを読む。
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
)
SELECT
  bd.batch_id AS batch_id,
  bd.deal_id AS deal_id,
  bd.member_id AS member_id,
  (
    SELECT MIN(c.day)
    FROM (
      -- 候補 1: 架電そのものがこの取引に付いている。
      SELECT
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
      WHERE a.deal_id = bd.deal_id
        AND a.activity_type = 'call'
        AND a.direction = 'outbound'
      UNION ALL
      -- 候補 2: 照合した HubSpot の通話がこの取引に付いている（HubSpot の通話 → Zoom の通話）。
      SELECT
        a.occurred_date AS day,
        a.deal_id AS own_deal_id,
        a.deal_via AS own_deal_via,
        h.deal_id AS matched_deal_id,
        h.deal_via AS matched_deal_via
      FROM ops_activities h
      JOIN ops_call_matches m ON m.hubspot_activity_id = h.activity_id
      JOIN ops_activities a ON a.activity_id = m.zoom_activity_id
      JOIN ops_metric_definitions d
        ON d.metric = 'calls'
       AND d.source = a.source
       AND d.valid_from_month <= substr(a.occurred_date, 1, 7)
       AND (d.valid_to_month IS NULL OR substr(a.occurred_date, 1, 7) < d.valid_to_month)
      WHERE h.deal_id = bd.deal_id
        AND a.activity_type = 'call'
        AND a.direction = 'outbound'
    ) c
    WHERE (
      CASE
        WHEN c.own_deal_id IS NOT NULL AND c.own_deal_via = 'direct' THEN c.own_deal_id
        WHEN c.matched_deal_id IS NOT NULL AND c.matched_deal_via = 'direct' THEN c.matched_deal_id
        WHEN c.own_deal_id IS NOT NULL AND c.own_deal_via = 'contact' THEN c.own_deal_id
        WHEN c.matched_deal_id IS NOT NULL AND c.matched_deal_via = 'contact' THEN c.matched_deal_id
        ELSE NULL
      END
    ) = bd.deal_id
      AND c.day >= b.distributed_on
      AND (b.closes_on IS NULL OR c.day < b.closes_on)
  ) AS first_call_date,
  (
    SELECT MIN(e.occurred_date)
    FROM ops_funnel_events e
    JOIN ops_metric_definitions d
      ON d.metric = 'appointments'
     AND d.source = e.source
     AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
     AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
    WHERE e.deal_id = bd.deal_id
      AND e.event_type = 'appointment'
      AND (
        substr(e.source_event_key, 1, 8) <> 'derive:v'
        OR substr(
          e.source_event_key,
          1,
          length('derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':')
        ) = 'derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':'
      )
      AND e.occurred_date >= b.distributed_on
      AND e.occurred_date <= date(
        b.distributed_on,
        '+' || CAST((SELECT value FROM ops_settings WHERE key = 'list_batch.outcome_days') AS INTEGER) || ' days'
      )
      AND bd.batch_id = (
        SELECT bd2.batch_id
        FROM ops_list_batch_deals bd2
        JOIN ops_list_batches b2 ON b2.batch_id = bd2.batch_id
        WHERE bd2.deal_id = bd.deal_id
          AND b2.distributed_on <= e.occurred_date
        ORDER BY b2.distributed_on DESC, b2.batch_id DESC
        LIMIT 1
      )
  ) AS appointment_date,
  (
    SELECT MIN(e.occurred_date)
    FROM ops_funnel_events e
    JOIN ops_metric_definitions d
      ON d.metric = 'meetings_held'
     AND d.source = e.source
     AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
     AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
    WHERE e.deal_id = bd.deal_id
      AND e.event_type = 'meeting_held'
      AND (
        substr(e.source_event_key, 1, 8) <> 'derive:v'
        OR substr(
          e.source_event_key,
          1,
          length('derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':')
        ) = 'derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':'
      )
      AND e.occurred_date >= b.distributed_on
      AND e.occurred_date <= date(
        b.distributed_on,
        '+' || CAST((SELECT value FROM ops_settings WHERE key = 'list_batch.outcome_days') AS INTEGER) || ' days'
      )
      AND bd.batch_id = (
        SELECT bd2.batch_id
        FROM ops_list_batch_deals bd2
        JOIN ops_list_batches b2 ON b2.batch_id = bd2.batch_id
        WHERE bd2.deal_id = bd.deal_id
          AND b2.distributed_on <= e.occurred_date
        ORDER BY b2.distributed_on DESC, b2.batch_id DESC
        LIMIT 1
      )
  ) AS meeting_held_date,
  (
    SELECT MIN(e.occurred_date)
    FROM ops_funnel_events e
    JOIN ops_metric_definitions d
      ON d.metric = 'won'
     AND d.source = e.source
     AND d.valid_from_month <= substr(e.occurred_date, 1, 7)
     AND (d.valid_to_month IS NULL OR substr(e.occurred_date, 1, 7) < d.valid_to_month)
    WHERE e.deal_id = bd.deal_id
      AND e.event_type = 'won'
      AND (
        substr(e.source_event_key, 1, 8) <> 'derive:v'
        OR substr(
          e.source_event_key,
          1,
          length('derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':')
        ) = 'derive:v' || (SELECT value FROM ops_settings WHERE key = 'funnel.rule_version') || ':'
      )
      AND e.occurred_date >= b.distributed_on
      AND e.occurred_date <= date(
        b.distributed_on,
        '+' || CAST((SELECT value FROM ops_settings WHERE key = 'list_batch.outcome_days') AS INTEGER) || ' days'
      )
      AND bd.batch_id = (
        SELECT bd2.batch_id
        FROM ops_list_batch_deals bd2
        JOIN ops_list_batches b2 ON b2.batch_id = bd2.batch_id
        WHERE bd2.deal_id = bd.deal_id
          AND b2.distributed_on <= e.occurred_date
        ORDER BY b2.distributed_on DESC, b2.batch_id DESC
        LIMIT 1
      )
  ) AS won_date
-- 回は主キーで 1 行に決まる。LEFT JOIN にしているのは、0002 のビューが
-- （回が無い行も、値を全部 NULL にして）行として出していたため（結果を変えない）。
FROM ops_list_batch_deals bd
LEFT JOIN ops_list_batches b ON b.batch_id = bd.batch_id,
settings_guard
WHERE settings_guard.ok = '1';
