-- RL07 の架空のサンプル（録画・参加者・区切り・案内・CS の案件と MTG）。
-- 仕様: docs/rikurozi_ops/tasks/RL07-recording-deal-linking.md の「サンプル」
-- RL01 の load_sample の上に当てる（取引 1〜3・メンバー m-002 を使う）。値はすべて架空。
-- 部屋の番号はすべて sample-room-1、主催者はすべて m-002。時刻は UTC（日本時間は +9 時間）。

-- ===== 案内（source hubspot、sent_at・recipient_names は NULL） =====
INSERT INTO ops_meeting_invitations
  (invitation_id, deal_id, zoom_meeting_id, occurrence_key, scheduled_at, scheduled_date,
   recipient_names, sent_at, source_updated_at, source, source_key) VALUES
  (1, 1, 'sample-room-1', 'sample-occ-1a', '2027-01-08T01:10:00Z', '2027-01-08', NULL, NULL, '2027-01-05T00:00:00Z', 'hubspot', 'sample-inv-1'),
  (2, 2, 'sample-room-1', 'sample-occ-2a', '2027-01-08T05:20:00Z', '2027-01-08', NULL, NULL, '2027-01-05T00:00:00Z', 'hubspot', 'sample-inv-2'),
  (3, 3, 'sample-room-1', 'sample-occ-3', '2027-01-09T01:00:00Z', '2027-01-09', NULL, NULL, '2027-01-02T00:00:00Z', 'hubspot', 'sample-inv-3'),
  (4, 3, 'sample-room-1', 'sample-occ-3', '2027-01-15T01:00:00Z', '2027-01-15', NULL, NULL, '2027-01-07T00:00:00Z', 'hubspot', 'sample-inv-4'),
  (5, 1, 'sample-room-1', 'sample-occ-1b', '2027-01-12T01:05:00Z', '2027-01-12', NULL, NULL, '2027-01-10T00:00:00Z', 'hubspot', 'sample-inv-5'),
  (6, 2, 'sample-room-1', 'sample-occ-2b', '2027-01-13T01:15:00Z', '2027-01-13', NULL, NULL, '2027-01-11T00:00:00Z', 'hubspot', 'sample-inv-6');

-- ===== 録画（start_date は start_at の日本時間の日） =====
INSERT INTO ops_meeting_recordings
  (recording_id, zoom_meeting_uuid, zoom_meeting_id, host_member_id, topic, start_at, start_date,
   duration_sec, participants_status, raw_id) VALUES
  (1, 'sample-uuid-1', 'sample-room-1', 'm-002', 'サンプル物流様 打ち合わせ', '2027-01-12T01:00:00Z', '2027-01-12', 1800, 'fetched', NULL),
  (2, 'sample-uuid-2', 'sample-room-1', 'm-002', '定例', '2027-01-13T01:00:00Z', '2027-01-13', 1800, 'fetched', NULL),
  (3, 'sample-uuid-3', 'sample-room-1', 'm-002', 'サンプル倉庫様', '2027-01-09T01:00:00Z', '2027-01-09', 1800, 'fetched', NULL),
  (4, 'sample-uuid-4', 'sample-room-1', 'm-002', '打ち合わせ', '2027-01-11T02:00:00Z', '2027-01-11', 1800, 'not_fetched', NULL),
  (5, 'sample-uuid-5', 'sample-room-1', 'm-002', '社内MTG', '2027-01-11T05:00:00Z', '2027-01-11', 1800, 'fetched', NULL),
  (6, 'sample-uuid-6', 'sample-room-1', 'm-002', 'サンプル運輸様', '2027-01-12T01:20:00Z', '2027-01-12', 1800, 'fetched', NULL),
  (7, 'sample-uuid-7', 'sample-room-1', 'm-002', '定例', '2027-01-12T01:25:00Z', '2027-01-12', 1800, 'fetched', NULL),
  (8, 'sample-uuid-8', 'sample-room-1', 'm-002', 'ご相談', '2027-01-14T01:00:00Z', '2027-01-14', 1800, 'fetched', NULL),
  (9, 'sample-uuid-9', 'sample-room-1', 'm-002', '定例', '2027-01-08T01:05:00Z', '2027-01-08', 1800, 'fetched', NULL);

-- ===== 参加者（社外は「ゲスト」。社名・人名に当たらない。録画 4 は取れていないので無し） =====
INSERT INTO ops_meeting_participants (recording_id, seq, display_name, is_internal) VALUES
  (1, 1, 'サンプルB', 1), (1, 2, 'ゲスト', 0),
  (2, 1, 'サンプルB', 1), (2, 2, 'ゲスト', 0),
  (3, 1, 'サンプルB', 1), (3, 2, 'ゲスト', 0),
  (5, 1, 'サンプルB', 1), (5, 2, 'サンプルA', 1),
  (6, 1, 'サンプルB', 1), (6, 2, 'ゲスト', 0),
  (7, 1, 'サンプルB', 1), (7, 2, 'ゲスト', 0),
  (8, 1, 'サンプルB', 1), (8, 2, 'ゲスト', 0),
  (9, 1, 'サンプルB', 1), (9, 2, 'ゲスト', 0);

-- ===== 区切り（録画ごとに 1 つ。segment_id は録画と同じ番号） =====
INSERT INTO ops_meeting_segments (segment_id, recording_id, seq, start_offset_sec, end_offset_sec) VALUES
  (1, 1, 1, 0, NULL), (2, 2, 1, 0, NULL), (3, 3, 1, 0, NULL),
  (4, 4, 1, 0, NULL), (5, 5, 1, 0, NULL), (6, 6, 1, 0, NULL),
  (7, 7, 1, 0, NULL), (8, 8, 1, 0, NULL), (9, 9, 1, 0, NULL);

-- ===== CS（取引 3 の案件と、その kickoff の MTG） =====
INSERT INTO ops_cs_engagements (engagement_id, deal_id, received_at, received_date, status) VALUES
  (1, 3, '2027-01-08T00:00:00Z', '2027-01-08', 'active');

INSERT INTO ops_cs_meetings
  (cs_meeting_id, engagement_id, kind, seq, scheduled_at, held_at, held_date, source, source_key, held_source_key) VALUES
  (1, 1, 'kickoff', NULL, '2027-01-09T01:00:00Z', '2027-01-09T01:00:00Z', '2027-01-09', 'manual', 'sample:kickoff-3', NULL);
