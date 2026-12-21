-- RL07: Zoom の録画と取引の結び付け。
-- 仕様: docs/rikurozi_ops/tasks/RL07-recording-deal-linking.md
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.6・§5
--
-- 番号は予約していた 0007 ではなく 0028（RL07 は RL38 の 0027 のあとに入るので、次の空き番号を使う。
-- 0007 にすると、新しい DB では 0008〜0027 より先に当たる）。
-- 🔒 の列（件名・参加者名・宛名）は個人情報に当たりうる。書き出し・ログには出さない。

-- 録画 1 本 ＝ 1 行。zoom_meeting_uuid は回ごとに違うのでキー。zoom_meeting_id は部屋の番号でキーにしない。
CREATE TABLE ops_meeting_recordings (
  recording_id INTEGER PRIMARY KEY,
  zoom_meeting_uuid TEXT NOT NULL UNIQUE,
  zoom_meeting_id TEXT NOT NULL,
  host_member_id TEXT REFERENCES ops_members (member_id),
  topic TEXT,
  start_at TEXT NOT NULL,
  start_date TEXT NOT NULL,
  duration_sec INTEGER CHECK (duration_sec >= 0),
  participants_status TEXT NOT NULL CHECK (participants_status IN ('fetched', 'not_fetched')),
  raw_id INTEGER REFERENCES ops_raw_records (raw_id)
) STRICT;

CREATE INDEX ops_meeting_recordings_room ON ops_meeting_recordings (zoom_meeting_id);
CREATE INDEX ops_meeting_recordings_start_date ON ops_meeting_recordings (start_date);

-- 参加者。display_name は 🔒。
CREATE TABLE ops_meeting_participants (
  recording_id INTEGER NOT NULL REFERENCES ops_meeting_recordings (recording_id),
  seq INTEGER NOT NULL,
  display_name TEXT,
  is_internal INTEGER NOT NULL CHECK (is_internal IN (0, 1)),
  PRIMARY KEY (recording_id, seq)
) STRICT;

-- 録画の区切り。モック版は 1 本の録画に 1 つ（seq 1、offset 0、end NULL）。
CREATE TABLE ops_meeting_segments (
  segment_id INTEGER PRIMARY KEY,
  recording_id INTEGER NOT NULL REFERENCES ops_meeting_recordings (recording_id),
  seq INTEGER NOT NULL,
  start_offset_sec INTEGER NOT NULL DEFAULT 0,
  end_offset_sec INTEGER,
  UNIQUE (recording_id, seq)
) STRICT;

-- 会議の案内（HubSpot の会議）。occurrence_key は会議の回のキー（再送・日程変更は同じ回）。
-- recipient_names は 🔒（案内の宛名。`、` 区切り）。
CREATE TABLE ops_meeting_invitations (
  invitation_id INTEGER PRIMARY KEY,
  deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  zoom_meeting_id TEXT NOT NULL,
  occurrence_key TEXT NOT NULL,
  scheduled_at TEXT NOT NULL,
  scheduled_date TEXT NOT NULL,
  recipient_names TEXT,
  sent_at TEXT,
  source_updated_at TEXT,
  source TEXT NOT NULL,
  source_key TEXT NOT NULL,
  UNIQUE (source, source_key)
) STRICT;

CREATE INDEX ops_meeting_invitations_room ON ops_meeting_invitations (zoom_meeting_id);

-- 区切りの結び付け。人が決めたもの（method = 'manual'）は自動で上書きしない。
CREATE TABLE ops_segment_links (
  segment_id INTEGER PRIMARY KEY REFERENCES ops_meeting_segments (segment_id),
  deal_id INTEGER REFERENCES ops_deals (deal_id),
  status TEXT NOT NULL CHECK (status IN ('linked', 'pending', 'internal_only')),
  reason_code TEXT NOT NULL,
  method TEXT NOT NULL CHECK (method IN ('auto', 'manual')),
  rule TEXT NOT NULL,
  decided_by TEXT NOT NULL,
  decided_at TEXT NOT NULL,
  CHECK ((status = 'linked') = (deal_id IS NOT NULL))
) STRICT;

-- 保留の区切りの候補の取引（人が選ぶため）。
CREATE TABLE ops_segment_link_candidates (
  segment_id INTEGER NOT NULL REFERENCES ops_meeting_segments (segment_id),
  deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  PRIMARY KEY (segment_id, deal_id)
) STRICT;

-- CS の MTG と区切りの対応（1 つの区切りは 1 つの MTG にだけ）。link_segments が毎回作り直す。
CREATE TABLE ops_cs_meeting_segments (
  segment_id INTEGER PRIMARY KEY REFERENCES ops_meeting_segments (segment_id),
  cs_meeting_id INTEGER NOT NULL REFERENCES ops_cs_meetings (cs_meeting_id)
) STRICT;

-- 保留の一覧。candidate_deal_ids は候補の deal_id を小さい順に `,` でつないだもの（無ければ NULL）。
CREATE VIEW ops_v_segment_link_queue AS
SELECT
  l.segment_id AS segment_id,
  s.recording_id AS recording_id,
  r.start_at AS start_at,
  l.reason_code AS reason_code,
  (SELECT group_concat(deal_id, ',')
     FROM (SELECT c.deal_id AS deal_id
             FROM ops_segment_link_candidates c
            WHERE c.segment_id = l.segment_id
            ORDER BY c.deal_id)) AS candidate_deal_ids
FROM ops_segment_links l
JOIN ops_meeting_segments s ON s.segment_id = l.segment_id
JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
WHERE l.status = 'pending';

-- 録画の業務日 × 主催者ごとの結び付いた数。segments には、まだ結び付けを流していない区切りも入る。
CREATE VIEW ops_v_recording_link_rate AS
SELECT
  r.start_date AS day,
  r.host_member_id AS host_member_id,
  COUNT(*) AS segments,
  SUM(CASE WHEN l.status = 'linked' THEN 1 ELSE 0 END) AS linked,
  SUM(CASE WHEN l.status = 'pending' THEN 1 ELSE 0 END) AS pending,
  SUM(CASE WHEN l.status = 'internal_only' THEN 1 ELSE 0 END) AS internal_only
FROM ops_meeting_segments s
JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
LEFT JOIN ops_segment_links l ON l.segment_id = s.segment_id
GROUP BY r.start_date, r.host_member_id;
