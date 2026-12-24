-- RL05 のテストだけで使う架空の得意（`ops_cs_member_specialties`）。
-- 仕様: docs/rikurozi_ops/tasks/RL05-cs-engagement-classification-assignment.md
-- 値・重みは表の行で持つ（[仮・一般論]）。人が入れる画面・CLI はこのタスクでは作らない。

INSERT OR IGNORE INTO ops_cs_member_specialties (member_id, axis, value) VALUES
  ('m-007', 'job_category', 'driver_logistics'),
  ('m-006', 'region', 'kanto');
