-- RL04: ステージの記録から出来事を作る決まり（表 1 つと初期の行）と、通話の照合のビュー 1 本。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.4・§6.1〜§6.6
-- 仕様: docs/rikurozi_ops/tasks/RL04-funnel-derivation-and-call-matching.md
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ、業務日 *_date / day は日本時間の YYYY-MM-DD。
--         すべて STRICT。外部キーは接続のたびに PRAGMA foreign_keys = ON で有効にする
--         （マイグレーションの中では変えない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。
--
-- 決まりの行は版（rule_version）で持つ。オーナーとの確認で変わったら、既存の行は変えず、
-- 新しい版の行を足す（集計に使う版は ops_settings の funnel.rule_version）。

-- ============================================================
-- 決まりの表
-- ============================================================

-- どのステージの記録をどの出来事にするか（設計 §6.1〜§6.6）。
-- stage が NULL の行は、そのパイプラインのどのステージでも当たる。
-- from_pipeline がある行は、その取引の直前の記録のパイプラインが一致するときだけ当たる。
-- decision_level が from_property の行は、商談属性 shoudanzokusei から区分を決める。
-- credit_date_property がある行は、その取得日の月が出来事の月と同じときだけ credit_role の人に付ける。
CREATE TABLE ops_stage_event_map (
  rule_version INTEGER NOT NULL CHECK (rule_version >= 1),
  pipeline TEXT NOT NULL,
  stage TEXT,
  from_pipeline TEXT,
  event_type TEXT NOT NULL CHECK (
    event_type IN ('contact', 'appointment', 'appointment_cancelled', 'meeting_held', 'yomi', 'won', 'lost')
  ),
  decision_level TEXT CHECK (decision_level IN ('person', 'decider', 'approver', 'from_property')),
  agreed INTEGER CHECK (agreed IN (0, 1)),
  detail TEXT,
  credit_role TEXT NOT NULL CHECK (
    credit_role IN ('owner', 'appointment_setter', 'bpo_appointment_setter', 'contact_recorder')
  ),
  credit_date_property TEXT,
  once_per TEXT NOT NULL CHECK (once_per IN ('deal_day', 'deal', 'deal_detail')),
  -- NULL を含むので、同じ組の重複はこの制約では防げない。INSERT の前に自分で避け、テストで行数を確かめる。
  UNIQUE (rule_version, pipeline, stage, from_pipeline, event_type)
) STRICT;

-- ============================================================
-- 初期の行（版 1。設計 §6 と同じステージ ID）
-- ============================================================

-- 接触（新規営業のアポ前パイプライン。取引 × 業務日で 1 件）
INSERT INTO ops_stage_event_map
  (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
   credit_role, credit_date_property, once_per) VALUES
  (1, 'default', 'closedwon', NULL, 'contact', 'person', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '122445644', NULL, 'contact', 'person', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '122445645', NULL, 'contact', 'person', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '1435377571', NULL, 'contact', 'decider', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '1435377572', NULL, 'contact', 'decider', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '1435440973', NULL, 'contact', 'approver', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '1435376679', NULL, 'contact', 'approver', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '1332175104', NULL, 'contact', 'from_property', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '1366400580', NULL, 'contact', 'from_property', NULL, NULL, 'owner', NULL, 'deal_day'),
  (1, 'default', '51997752', NULL, 'contact', 'from_property', NULL, NULL, 'owner', NULL, 'deal_day');

-- アポ（入った日ごとに 1 件。取得日の月が同じときだけ取得者に付ける）
INSERT INTO ops_stage_event_map
  (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
   credit_role, credit_date_property, once_per) VALUES
  (1, '21724969', '52035886', NULL, 'appointment', NULL, NULL, NULL,
   'appointment_setter', 'aposyutokubi', 'deal_day'),
  (1, '753186575', '1095457875', NULL, 'appointment', NULL, NULL, NULL,
   'bpo_appointment_setter', 'bpo_appo_date', 'deal_day');

-- アポのキャンセル（取得日は見ない。アポ数からは引かない）
INSERT INTO ops_stage_event_map
  (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
   credit_role, credit_date_property, once_per) VALUES
  (1, '21724969', '1422048803', NULL, 'appointment_cancelled', NULL, NULL, NULL,
   'appointment_setter', NULL, 'deal_day'),
  (1, '21724969', '1422048804', NULL, 'appointment_cancelled', NULL, NULL, NULL,
   'appointment_setter', NULL, 'deal_day');

-- 商談（取引で 1 件）
INSERT INTO ops_stage_event_map
  (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
   credit_role, credit_date_property, once_per) VALUES
  (1, '21724969', '52035887', NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '21724969', '52035888', NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '21724969', '52035889', NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '21724969', '52035890', NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '21724969', '52035891', NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '21724969', '52017683', NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '62583420', NULL, NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '22417753', NULL, NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '21596025', NULL, NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '913508269', NULL, NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal'),
  (1, '753186575', '1325086466', NULL, 'meeting_held', 'from_property', NULL, NULL, 'owner', NULL, 'deal');

-- ヨミ（同じ detail で 1 件）
INSERT INTO ops_stage_event_map
  (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
   credit_role, credit_date_property, once_per) VALUES
  (1, '21724969', '52035888', NULL, 'yomi', 'person', 1, 'D', 'owner', NULL, 'deal_detail'),
  (1, '21724969', '52035889', NULL, 'yomi', 'decider', 1, 'C', 'owner', NULL, 'deal_detail'),
  (1, '21724969', '52035890', NULL, 'yomi', 'approver', 1, 'B', 'owner', NULL, 'deal_detail'),
  (1, '21724969', '52035891', NULL, 'yomi', 'approver', 1, 'A', 'owner', NULL, 'deal_detail');

-- 成約（取引で 1 件）
INSERT INTO ops_stage_event_map
  (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
   credit_role, credit_date_property, once_per) VALUES
  (1, '21724969', '52017683', NULL, 'won', NULL, NULL, NULL, 'owner', NULL, 'deal');

-- 失注（商談パイプラインから商談済リードへ移ったとき。取引で 1 件）
INSERT INTO ops_stage_event_map
  (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
   credit_role, credit_date_property, once_per) VALUES
  (1, '62583420', NULL, '21724969', 'lost', NULL, NULL, NULL, 'owner', NULL, 'deal'),
  (1, '913508269', NULL, '21724969', 'lost', NULL, NULL, NULL, 'owner', NULL, 'deal');

-- ============================================================
-- ビュー: Zoom Phone の架電と HubSpot の通話の照合（設計 §4）
-- ============================================================

-- 外向きの call だけ。業務日 × メンバー（member_id が NULL の架電は NULL の行にまとめる）。
-- 何か 1 件ある日だけ出す。
-- matched は ops_call_matches で対応した Zoom Phone 側の件数。
-- zoom_only = zoom_calls - matched、hubspot_only = hubspot_calls - その日・その人の HubSpot 側で対応したもの。
-- 対応した 2 本の日や人が食い違う場合は、それぞれの側の日・人で数える。
CREATE VIEW ops_v_call_reconciliation AS
WITH zoom AS (
  SELECT occurred_date AS day, member_id AS member_id, COUNT(*) AS n
  FROM ops_activities
  WHERE source = 'zoom_phone'
    AND activity_type = 'call'
    AND direction = 'outbound'
  GROUP BY occurred_date, member_id
),
hubspot AS (
  SELECT occurred_date AS day, member_id AS member_id, COUNT(*) AS n
  FROM ops_activities
  WHERE source = 'hubspot'
    AND activity_type = 'call'
    AND direction = 'outbound'
  GROUP BY occurred_date, member_id
),
matched_zoom AS (
  SELECT z.occurred_date AS day, z.member_id AS member_id, COUNT(*) AS n
  FROM ops_call_matches m
  JOIN ops_activities z ON z.activity_id = m.zoom_activity_id
  WHERE z.source = 'zoom_phone'
    AND z.activity_type = 'call'
    AND z.direction = 'outbound'
  GROUP BY z.occurred_date, z.member_id
),
matched_hubspot AS (
  SELECT h.occurred_date AS day, h.member_id AS member_id, COUNT(*) AS n
  FROM ops_call_matches m
  JOIN ops_activities h ON h.activity_id = m.hubspot_activity_id
  WHERE h.source = 'hubspot'
    AND h.activity_type = 'call'
    AND h.direction = 'outbound'
  GROUP BY h.occurred_date, h.member_id
),
keys AS (
  SELECT day, member_id FROM zoom
  UNION
  SELECT day, member_id FROM hubspot
)
SELECT
  k.day AS day,
  k.member_id AS member_id,
  COALESCE(z.n, 0) AS zoom_calls,
  COALESCE(h.n, 0) AS hubspot_calls,
  COALESCE(mz.n, 0) AS matched,
  COALESCE(z.n, 0) - COALESCE(mz.n, 0) AS zoom_only,
  COALESCE(h.n, 0) - COALESCE(mh.n, 0) AS hubspot_only
FROM keys k
LEFT JOIN zoom z ON z.day = k.day AND z.member_id IS k.member_id
LEFT JOIN hubspot h ON h.day = k.day AND h.member_id IS k.member_id
LEFT JOIN matched_zoom mz ON mz.day = k.day AND mz.member_id IS k.member_id
LEFT JOIN matched_hubspot mh ON mh.day = k.day AND mh.member_id IS k.member_id
WHERE COALESCE(z.n, 0) + COALESCE(h.n, 0) > 0;
