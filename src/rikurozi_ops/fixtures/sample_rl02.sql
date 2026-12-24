-- RL02 の架空サンプル（RL01 の sample.sql の上に足す）。
-- 社名は「株式会社サンプル物流」、人名は「サンプルA」のように架空の値だけ。
-- 時刻 *_at は UTC、業務日 *_date は日本時間。時刻は業務日の日本時間 11:00（UTC 02:00）。
-- ID は RL01 の sample.sql の続き（取引 7、活動 43〜47、出来事 11、配布の回 3）。
-- RL01 のサンプルに行が増えたら、ここを足す前に衝突しないか確かめること。

-- ===== 活動（通話） =====
-- rl02-zp-1: 同じユニットの別の人が同じ取引に架電する（ユニット・全体では 1 件）
-- rl02-zp-2 / rl02-hs-2: 架電そのものに取引が無く、HubSpot の通話との照合で付く
-- rl02-zp-3 / rl02-hs-3: 照合した HubSpot の通話がコンタクト経由だけ（消化に入り、内訳のコンタクト経由にも数える）
INSERT INTO ops_activities
  (activity_id, source, source_activity_id, activity_type, member_id, deal_id, company_id,
   occurred_at, occurred_date, duration_sec, direction, call_result, counterpart_tail, deal_via, raw_id) VALUES
  (43, 'zoom_phone', 'rl02-zp-1', 'call', 'm-001', 2, NULL, '2027-01-12T02:00:00Z', '2027-01-12', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (44, 'zoom_phone', 'rl02-zp-2', 'call', 'm-003', NULL, NULL, '2027-01-12T02:00:00Z', '2027-01-12', NULL, 'outbound', 'no_answer', NULL, NULL, NULL),
  (45, 'hubspot', 'rl02-hs-2', 'call', 'm-003', 5, NULL, '2027-01-12T02:00:00Z', '2027-01-12', NULL, 'outbound', 'no_answer', NULL, 'direct', NULL),
  (46, 'zoom_phone', 'rl02-zp-3', 'call', 'm-002', NULL, NULL, '2027-02-02T02:00:00Z', '2027-02-02', NULL, 'outbound', 'no_answer', NULL, NULL, NULL),
  (47, 'hubspot', 'rl02-hs-3', 'call', 'm-002', 4, NULL, '2027-02-02T02:00:00Z', '2027-02-02', NULL, 'outbound', 'no_answer', NULL, 'contact', NULL);

-- ===== Zoom Phone と HubSpot の通話の対応 =====
INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at) VALUES
  (44, 45, 'tail9_3min:v1', '2027-02-03T00:00:00Z'),
  (46, 47, 'tail9_3min:v1', '2027-02-03T00:00:00Z');

-- ===== 配布の回 3（リスト 1 を 2 月に配り直し。取引 1 は回 1 で配ったものを配り直した） =====
INSERT INTO ops_list_batches (batch_id, list_id, batch_key, distributed_on, closes_on) VALUES
  (3, 1, '2027-02', '2027-02-01', NULL);

INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES
  (3, 1, 'm-002'),
  (3, 4, 'm-002');

-- ===== 計上の取引（取引 1 から作られた別の取引。どの回にも入らない） =====
INSERT INTO ops_deals (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at) VALUES
  (7, 'sample-d-7', 1, 'サンプル計上_株式会社サンプル物流_本社', '22417753', 'sample-stage-acct-1', 'm-002', '2027-03-10T03:00:00Z');

INSERT INTO ops_deal_links (from_deal_id, to_deal_id, link_type, source) VALUES
  (1, 7, 'accounting', 'hubspot');

-- ===== 取引 1 の担当替え（回への付け方は変わらない） =====
INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at) VALUES
  (1, 'owner', 'm-001', 'hs-owner-001', '2027-02-15T00:00:00Z');

-- ===== 出来事（配り直しから約 1 か月後、最初の配布から 2 か月後の成約） =====
INSERT INTO ops_funnel_events
  (event_id, deal_id, member_id, event_type, occurred_at, occurred_date, decision_level, agreed, detail, source, source_event_key) VALUES
  (11, 1, 'm-002', 'won', '2027-03-10T02:00:00Z', '2027-03-10', NULL, NULL, NULL, 'hubspot', 'rl02-won-1');
