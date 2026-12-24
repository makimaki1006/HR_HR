-- RL41: 定期 MTG のステージ（定期3〜定期11）を足し、定期 MTG を回の番号で分けない。
-- 仕様: docs/rikurozi_ops/tasks/RL41-cs-results-and-regular-meetings.md
-- 決定（2026-12-21 オーナー）: 定期1〜11 は 1 つの「定期 MTG」として扱い、回の番号で分けない。
-- 既存マイグレーションは書き換えない（0006 の行はここで直す）。

-- 定期1・定期2 の回の番号を外す（定期 MTG は kind = 'regular' だけで見る）。
UPDATE ops_cs_meeting_stage_map SET seq = NULL WHERE kind = 'regular';

-- 定期3〜定期11（リクロジ_納品管理 21596025 のステージ）。
-- 求人出稿完了・継続MTG前_壁打ち済・ヨミ 4 段・継続_定期実施前（早巻き）は MTG として数えない（入れない）。
INSERT OR IGNORE INTO ops_cs_meeting_stage_map (stage, kind, seq) VALUES
  ('164378752', 'regular', NULL),
  ('164378755', 'regular', NULL),
  ('164378758', 'regular', NULL),
  ('1177549843', 'regular', NULL),
  ('1177549844', 'regular', NULL),
  ('1177549845', 'regular', NULL),
  ('1177549846', 'regular', NULL),
  ('1177549847', 'regular', NULL),
  ('1177549848', 'regular', NULL);

-- ステージの記録から作った定期 MTG の回の番号も外す（人が入れた予定の行はそのまま。
-- 突き合わせは定期 MTG なら回の番号を見ない。cs_meetings.rs）。
UPDATE ops_cs_meetings SET seq = NULL WHERE kind = 'regular' AND source = 'hubspot';
