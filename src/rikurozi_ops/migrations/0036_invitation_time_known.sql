-- RL40c: 案内の行に「予定の時刻が分かるか」を持たせる。
-- 仕様: docs/rikurozi_ops/tasks/RL40-meeting-handoff-import.md（RL40c）
--
-- メールの案内で時刻（jikan）が読めない回は、scheduled_at を日本時間の 0 時にして入れている。
-- #577 は時刻が読めない取引を予定の手がかりに使わないので、結び付け（link.rs）でもそろえるための印。
-- 1 = 時刻が分かる（HubSpot の会議・時刻を読めたメールの案内）、0 = 時刻が分からない（0 時は仮の値）。
ALTER TABLE ops_meeting_invitations
  ADD COLUMN scheduled_time_known INTEGER NOT NULL DEFAULT 1 CHECK (scheduled_time_known IN (0, 1));

-- 入っている行を直す（設計役の案、オーナー未合意）。メールの案内で日本時間の 0 時ちょうどの行は、
-- 時刻が読めずに 0 時にした回とみなす（本当に「0:00」と書かれた予定も 0 になるが、商談では起きにくい）。
-- 次に同じ取引の受け渡しを取り込むと、取り込みが正しい値で入れ直す。
UPDATE ops_meeting_invitations
   SET scheduled_time_known = 0
 WHERE source = 'hubspot_email' AND substr(scheduled_at, 12) = '15:00:00Z';
