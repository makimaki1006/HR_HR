-- RL01 の架空サンプル。社名は「株式会社サンプル物流」、人名は「サンプルA」のように架空の値だけ。
-- 時刻 *_at は UTC、業務日 *_date は日本時間。
-- 各取引・活動・出来事の時刻は、特に書いていなければその業務日の日本時間 11:00（UTC 02:00）。
-- 活動（通話）の時刻は日本時間 10:00〜17:00（UTC 01:00〜08:00）の範囲で 30 分刻みに置いた。
-- ops_raw_records・ops_deal_stage_history・ops_call_matches は入れない（空）。

-- ===== 暦（2027-01 の 31 日。営業日は 19 日。2 月は入れない） =====
INSERT INTO ops_calendar_days (day, month, is_business_day, note) VALUES
  ('2027-01-01', '2027-01', 0, '元日'),
  ('2027-01-02', '2027-01', 0, NULL),
  ('2027-01-03', '2027-01', 0, NULL),
  ('2027-01-04', '2027-01', 1, NULL),
  ('2027-01-05', '2027-01', 1, NULL),
  ('2027-01-06', '2027-01', 1, NULL),
  ('2027-01-07', '2027-01', 1, NULL),
  ('2027-01-08', '2027-01', 1, NULL),
  ('2027-01-09', '2027-01', 0, NULL),
  ('2027-01-10', '2027-01', 0, NULL),
  ('2027-01-11', '2027-01', 0, '成人の日'),
  ('2027-01-12', '2027-01', 1, NULL),
  ('2027-01-13', '2027-01', 1, NULL),
  ('2027-01-14', '2027-01', 1, NULL),
  ('2027-01-15', '2027-01', 1, NULL),
  ('2027-01-16', '2027-01', 0, NULL),
  ('2027-01-17', '2027-01', 0, NULL),
  ('2027-01-18', '2027-01', 1, NULL),
  ('2027-01-19', '2027-01', 1, NULL),
  ('2027-01-20', '2027-01', 1, NULL),
  ('2027-01-21', '2027-01', 1, NULL),
  ('2027-01-22', '2027-01', 1, NULL),
  ('2027-01-23', '2027-01', 0, NULL),
  ('2027-01-24', '2027-01', 0, NULL),
  ('2027-01-25', '2027-01', 1, NULL),
  ('2027-01-26', '2027-01', 1, NULL),
  ('2027-01-27', '2027-01', 1, NULL),
  ('2027-01-28', '2027-01', 1, NULL),
  ('2027-01-29', '2027-01', 1, NULL),
  ('2027-01-30', '2027-01', 0, NULL),
  ('2027-01-31', '2027-01', 0, NULL);

-- ===== ユニット =====
INSERT INTO ops_units (unit_id, name, department, active_from, active_to) VALUES
  ('u-fs-1', 'FS 第1ユニット', 'fs', '2026-12-01', NULL),
  ('u-fs-2', 'FS 第2ユニット', 'fs', '2026-12-01', NULL),
  ('u-bpo-1', 'コールセンター', 'bpo', '2026-12-01', NULL),
  ('u-cs-1', 'CS 第1ユニット', 'cs', '2026-12-01', NULL);

-- ===== メンバー =====
INSERT INTO ops_members (member_id, display_name, role, department, cohort, joined_on, left_on) VALUES
  ('m-001', 'サンプルA', 'unit_lead', 'fs', NULL, NULL, NULL),
  ('m-002', 'サンプルB', 'player', 'fs', NULL, NULL, NULL),
  ('m-003', 'サンプルC', 'player', 'fs', '2027新卒', NULL, NULL),
  ('m-004', 'サンプルD', 'player', 'bpo', NULL, NULL, NULL),
  ('m-005', 'サンプルE', 'unit_lead', 'fs', NULL, NULL, NULL),
  ('m-006', 'サンプルF', 'player', 'cs', NULL, NULL, NULL),
  ('m-007', 'サンプルG', 'player', 'cs', NULL, NULL, NULL);

-- ===== 所属（m-003 は 2027-01-07 に u-fs-1 から u-fs-2 へ異動） =====
INSERT INTO ops_unit_memberships (member_id, unit_id, valid_from, valid_to) VALUES
  ('m-001', 'u-fs-1', '2026-12-01', NULL),
  ('m-002', 'u-fs-1', '2026-12-01', NULL),
  ('m-003', 'u-fs-1', '2027-01-04', '2027-01-07'),
  ('m-003', 'u-fs-2', '2027-01-07', NULL),
  ('m-004', 'u-bpo-1', '2026-12-01', NULL),
  ('m-005', 'u-fs-2', '2026-12-01', NULL),
  ('m-006', 'u-cs-1', '2026-12-01', NULL),
  ('m-007', 'u-cs-1', '2026-12-01', NULL);

-- ===== 外部 ID の対応表 =====
INSERT INTO ops_member_identities (source, external_id, member_id) VALUES
  ('hubspot_owner', 'hs-owner-001', 'm-001'),
  ('hubspot_owner', 'hs-owner-002', 'm-002'),
  ('hubspot_owner', 'hs-owner-003', 'm-003'),
  ('hubspot_owner', 'hs-owner-004', 'm-004'),
  ('hubspot_owner', 'hs-owner-005', 'm-005'),
  ('hubspot_owner', 'hs-owner-006', 'm-006'),
  ('hubspot_owner', 'hs-owner-007', 'm-007'),
  ('zoom_phone_user', 'zp-user-001', 'm-001'),
  ('zoom_phone_user', 'zp-user-002', 'm-002'),
  ('zoom_phone_user', 'zp-user-003', 'm-003'),
  ('zoom_phone_user', 'zp-user-004', 'm-004'),
  ('zoom_phone_user', 'zp-user-005', 'm-005');

-- ===== 会社 =====
INSERT INTO ops_companies (company_id, hubspot_company_id, name) VALUES
  (1, 'sample-c-1', '株式会社サンプル物流'),
  (2, 'sample-c-2', 'サンプル運輸株式会社'),
  (3, 'sample-c-3', '有限会社サンプル倉庫');

-- ===== 取引（6 だけ 2027-01-20 作成、ほかは 2027-01-04 作成） =====
INSERT INTO ops_deals (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at) VALUES
  (1, 'sample-d-1', 1, '株式会社サンプル物流_本社', '21724969', '52035887', 'm-002', '2027-01-04T00:00:00Z'),
  (2, 'sample-d-2', 2, 'サンプル運輸株式会社', '21724969', '52035890', 'm-002', '2027-01-04T00:00:00Z'),
  (3, 'sample-d-3', 3, '有限会社サンプル倉庫', '21596025', '52016153', 'm-002', '2027-01-04T00:00:00Z'),
  (4, 'sample-d-4', NULL, 'サンプル候補4', 'default', 'decisionmakerboughtin', 'm-003', '2027-01-04T00:00:00Z'),
  (5, 'sample-d-5', NULL, 'サンプル候補5', 'default', 'appointmentscheduled', 'm-003', '2027-01-04T00:00:00Z'),
  (6, 'sample-d-6', 3, 'サブスク新規_有限会社サンプル倉庫', '22417753', 'sample-stage-acct-1', 'm-002', '2027-01-20T06:00:00Z');

-- ===== 取引のつながり（元の取引 3 → 計上の取引 6） =====
INSERT INTO ops_deal_links (from_deal_id, to_deal_id, link_type, source) VALUES
  (3, 6, 'accounting', 'hubspot');

-- ===== 取引の役割ごとの担当の履歴 =====
INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at) VALUES
  (1, 'owner', 'm-002', 'hs-owner-002', '2027-01-04T00:00:00Z'),
  (2, 'owner', 'm-002', 'hs-owner-002', '2027-01-04T00:00:00Z'),
  (3, 'owner', 'm-004', 'hs-owner-004', '2027-01-04T00:00:00Z'),
  (3, 'bpo_appointment_setter', 'm-004', 'hs-owner-004', '2027-01-05T02:00:00Z'),
  (3, 'owner', 'm-002', 'hs-owner-002', '2027-01-06T01:00:00Z'),
  (3, 'consultant', 'm-006', 'hs-owner-006', '2027-01-20T06:00:00Z'),
  (4, 'owner', 'm-003', 'hs-owner-003', '2027-01-04T00:00:00Z'),
  (5, 'owner', 'm-003', 'hs-owner-003', '2027-01-04T00:00:00Z');

-- ===== リストと配布の回 =====
INSERT INTO ops_lists (list_id, list_key, name, segment) VALUES
  (1, 'hubspot_import:サンプル取り込み_2027-01', 'サンプルリスト 物流 50-99名', NULL),
  (2, 'hubspot_pipeline:753186575', 'サンプルリスト コールセンター', NULL);

INSERT INTO ops_list_sources (source, source_key, list_id) VALUES
  ('hubspot_import', 'サンプル取り込み_2027-01', 1),
  ('manual', 'sample-alias-1', 1),
  ('hubspot_pipeline', '753186575', 2);

INSERT INTO ops_list_batches (batch_id, list_id, batch_key, distributed_on, closes_on) VALUES
  (1, 1, '2027-01', '2027-01-04', '2027-02-01'),
  (2, 2, '2027-01', '2027-01-04', '2027-02-01');

INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES
  (1, 1, 'm-002'),
  (1, 2, 'm-002'),
  (1, 4, 'm-003'),
  (1, 5, 'm-003'),
  (2, 3, 'm-004');

-- ===== 活動（通話） =====
-- m-002・2027-01-05・外向き 10 件（取引1 に 4・取引2 に 6、connected 3・no_answer 7）
INSERT INTO ops_activities
  (activity_id, source, source_activity_id, activity_type, member_id, deal_id, company_id,
   occurred_at, occurred_date, duration_sec, direction, call_result, counterpart_tail, deal_via, raw_id) VALUES
  (1, 'zoom_phone', 'zp-m002-20270105-01', 'call', 'm-002', 1, NULL, '2027-01-05T01:00:00Z', '2027-01-05', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (2, 'zoom_phone', 'zp-m002-20270105-02', 'call', 'm-002', 1, NULL, '2027-01-05T01:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (3, 'zoom_phone', 'zp-m002-20270105-03', 'call', 'm-002', 1, NULL, '2027-01-05T02:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (4, 'zoom_phone', 'zp-m002-20270105-04', 'call', 'm-002', 1, NULL, '2027-01-05T02:30:00Z', '2027-01-05', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (5, 'zoom_phone', 'zp-m002-20270105-05', 'call', 'm-002', 2, NULL, '2027-01-05T03:00:00Z', '2027-01-05', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (6, 'zoom_phone', 'zp-m002-20270105-06', 'call', 'm-002', 2, NULL, '2027-01-05T03:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (7, 'zoom_phone', 'zp-m002-20270105-07', 'call', 'm-002', 2, NULL, '2027-01-05T04:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (8, 'zoom_phone', 'zp-m002-20270105-08', 'call', 'm-002', 2, NULL, '2027-01-05T04:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (9, 'zoom_phone', 'zp-m002-20270105-09', 'call', 'm-002', 2, NULL, '2027-01-05T05:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (10, 'zoom_phone', 'zp-m002-20270105-10', 'call', 'm-002', 2, NULL, '2027-01-05T05:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL);

-- 上の 10 件と同じ通話の HubSpot 側の記録
INSERT INTO ops_activities
  (activity_id, source, source_activity_id, activity_type, member_id, deal_id, company_id,
   occurred_at, occurred_date, duration_sec, direction, call_result, counterpart_tail, deal_via, raw_id) VALUES
  (11, 'hubspot', 'hs-m002-20270105-01', 'call', 'm-002', 1, NULL, '2027-01-05T01:00:00Z', '2027-01-05', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (12, 'hubspot', 'hs-m002-20270105-02', 'call', 'm-002', 1, NULL, '2027-01-05T01:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (13, 'hubspot', 'hs-m002-20270105-03', 'call', 'm-002', 1, NULL, '2027-01-05T02:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (14, 'hubspot', 'hs-m002-20270105-04', 'call', 'm-002', 1, NULL, '2027-01-05T02:30:00Z', '2027-01-05', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (15, 'hubspot', 'hs-m002-20270105-05', 'call', 'm-002', 2, NULL, '2027-01-05T03:00:00Z', '2027-01-05', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (16, 'hubspot', 'hs-m002-20270105-06', 'call', 'm-002', 2, NULL, '2027-01-05T03:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (17, 'hubspot', 'hs-m002-20270105-07', 'call', 'm-002', 2, NULL, '2027-01-05T04:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (18, 'hubspot', 'hs-m002-20270105-08', 'call', 'm-002', 2, NULL, '2027-01-05T04:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (19, 'hubspot', 'hs-m002-20270105-09', 'call', 'm-002', 2, NULL, '2027-01-05T05:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (20, 'hubspot', 'hs-m002-20270105-10', 'call', 'm-002', 2, NULL, '2027-01-05T05:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL);

-- m-002・2027-01-05・着信 1 件（架電の数えない）
-- m-002・業務日 2027-01-06・1 件（UTC では 01-05 の 15:30 なので業務日が翌日になる）
INSERT INTO ops_activities
  (activity_id, source, source_activity_id, activity_type, member_id, deal_id, company_id,
   occurred_at, occurred_date, duration_sec, direction, call_result, counterpart_tail, deal_via, raw_id) VALUES
  (21, 'zoom_phone', 'zp-m002-20270105-11', 'call', 'm-002', 2, NULL, '2027-01-05T06:00:00Z', '2027-01-05', NULL, 'inbound', 'connected', NULL, 'direct', NULL),
  (22, 'zoom_phone', 'zp-m002-20270106-01', 'call', 'm-002', 1, NULL, '2027-01-05T15:30:00Z', '2027-01-06', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL);

-- m-003・2027-01-06・外向き 5 件（すべて取引4、connected 1・no_answer 4）
-- m-003・2027-01-07・外向き 4 件（すべて取引4、no_answer 4）
INSERT INTO ops_activities
  (activity_id, source, source_activity_id, activity_type, member_id, deal_id, company_id,
   occurred_at, occurred_date, duration_sec, direction, call_result, counterpart_tail, deal_via, raw_id) VALUES
  (23, 'zoom_phone', 'zp-m003-20270106-01', 'call', 'm-003', 4, NULL, '2027-01-06T01:00:00Z', '2027-01-06', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (24, 'zoom_phone', 'zp-m003-20270106-02', 'call', 'm-003', 4, NULL, '2027-01-06T01:30:00Z', '2027-01-06', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (25, 'zoom_phone', 'zp-m003-20270106-03', 'call', 'm-003', 4, NULL, '2027-01-06T02:00:00Z', '2027-01-06', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (26, 'zoom_phone', 'zp-m003-20270106-04', 'call', 'm-003', 4, NULL, '2027-01-06T02:30:00Z', '2027-01-06', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (27, 'zoom_phone', 'zp-m003-20270106-05', 'call', 'm-003', 4, NULL, '2027-01-06T03:00:00Z', '2027-01-06', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (28, 'zoom_phone', 'zp-m003-20270107-01', 'call', 'm-003', 4, NULL, '2027-01-07T01:00:00Z', '2027-01-07', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (29, 'zoom_phone', 'zp-m003-20270107-02', 'call', 'm-003', 4, NULL, '2027-01-07T01:30:00Z', '2027-01-07', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (30, 'zoom_phone', 'zp-m003-20270107-03', 'call', 'm-003', 4, NULL, '2027-01-07T02:00:00Z', '2027-01-07', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (31, 'zoom_phone', 'zp-m003-20270107-04', 'call', 'm-003', 4, NULL, '2027-01-07T02:30:00Z', '2027-01-07', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL);

-- m-004・2027-01-05・外向き 8 件（すべて取引3、connected 2・no_answer 6）
-- 担当者が分からない通話 1 件（member_id が NULL）
-- m-002・業務日 2027-02-01・1 件（暦に無い日）
INSERT INTO ops_activities
  (activity_id, source, source_activity_id, activity_type, member_id, deal_id, company_id,
   occurred_at, occurred_date, duration_sec, direction, call_result, counterpart_tail, deal_via, raw_id) VALUES
  (32, 'zoom_phone', 'zp-m004-20270105-01', 'call', 'm-004', 3, NULL, '2027-01-05T01:00:00Z', '2027-01-05', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (33, 'zoom_phone', 'zp-m004-20270105-02', 'call', 'm-004', 3, NULL, '2027-01-05T01:30:00Z', '2027-01-05', NULL, 'outbound', 'connected', NULL, 'direct', NULL),
  (34, 'zoom_phone', 'zp-m004-20270105-03', 'call', 'm-004', 3, NULL, '2027-01-05T02:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (35, 'zoom_phone', 'zp-m004-20270105-04', 'call', 'm-004', 3, NULL, '2027-01-05T02:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (36, 'zoom_phone', 'zp-m004-20270105-05', 'call', 'm-004', 3, NULL, '2027-01-05T03:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (37, 'zoom_phone', 'zp-m004-20270105-06', 'call', 'm-004', 3, NULL, '2027-01-05T03:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (38, 'zoom_phone', 'zp-m004-20270105-07', 'call', 'm-004', 3, NULL, '2027-01-05T04:00:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (39, 'zoom_phone', 'zp-m004-20270105-08', 'call', 'm-004', 3, NULL, '2027-01-05T04:30:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (40, 'zoom_phone', 'zp-unknown-20270105-01', 'call', NULL, NULL, NULL, '2027-01-05T03:15:00Z', '2027-01-05', NULL, 'outbound', 'no_answer', NULL, NULL, NULL),
  (41, 'zoom_phone', 'zp-m002-20270201-01', 'call', 'm-002', 1, NULL, '2027-02-01T01:00:00Z', '2027-02-01', NULL, 'outbound', 'connected', NULL, 'direct', NULL);

-- 商談メモ 1 件（本文は ops_activity_bodies に分ける）
INSERT INTO ops_activities
  (activity_id, source, source_activity_id, activity_type, member_id, deal_id, company_id,
   occurred_at, occurred_date, duration_sec, direction, call_result, counterpart_tail, deal_via, raw_id) VALUES
  (42, 'hubspot', 'hs-note-m002-20270108-01', 'note', 'm-002', 1, NULL, '2027-01-08T02:00:00Z', '2027-01-08', NULL, NULL, NULL, NULL, 'direct', NULL);

INSERT INTO ops_activity_bodies (activity_id, body_text) VALUES
  (42, 'サンプルの商談メモです。');

-- ===== 商流の出来事（手で入れたもの。source_event_key は derive:v で始めない） =====
INSERT INTO ops_funnel_events
  (event_id, deal_id, member_id, event_type, occurred_at, occurred_date, decision_level, agreed, detail, source, source_event_key) VALUES
  (1, 3, 'm-004', 'contact', '2027-01-05T02:00:00Z', '2027-01-05', 'decider', NULL, NULL, 'hubspot', 'sample-ev-01'),
  (2, 3, 'm-004', 'appointment', '2027-01-05T02:00:00Z', '2027-01-05', NULL, NULL, NULL, 'hubspot', 'sample-ev-02'),
  (3, 1, 'm-002', 'contact', '2027-01-05T02:00:00Z', '2027-01-05', 'person', NULL, NULL, 'hubspot', 'sample-ev-03'),
  (4, 2, 'm-002', 'contact', '2027-01-05T02:00:00Z', '2027-01-05', 'approver', NULL, NULL, 'hubspot', 'sample-ev-04'),
  (5, 2, 'm-002', 'appointment', '2027-01-05T02:00:00Z', '2027-01-05', NULL, NULL, NULL, 'hubspot', 'sample-ev-05'),
  (6, 1, 'm-002', 'appointment_cancelled', '2027-01-07T02:00:00Z', '2027-01-07', NULL, NULL, NULL, 'hubspot', 'sample-ev-06'),
  (7, 3, 'm-002', 'meeting_held', '2027-01-08T02:00:00Z', '2027-01-08', 'approver', NULL, NULL, 'hubspot', 'sample-ev-07'),
  (8, 2, 'm-002', 'meeting_held', '2027-01-08T02:00:00Z', '2027-01-08', 'approver', NULL, NULL, 'hubspot', 'sample-ev-08'),
  (9, 2, 'm-002', 'yomi', '2027-01-08T02:00:00Z', '2027-01-08', 'approver', 1, 'B', 'hubspot', 'sample-ev-09'),
  (10, 3, 'm-002', 'won', '2027-01-20T02:00:00Z', '2027-01-20', NULL, NULL, NULL, 'hubspot', 'sample-ev-10');

-- ===== 月の目標 =====
INSERT INTO ops_monthly_targets (month, scope_type, scope_id, metric, target_value) VALUES
  ('2027-01', 'member', 'm-002', 'calls', 400),
  ('2027-01', 'member', 'm-002', 'appointments', 10),
  ('2027-01', 'unit', 'u-fs-1', 'calls', 1200),
  ('2027-01', 'department', 'fs', 'appointments', 60);
