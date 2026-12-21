-- RL42: 継続 MTG を「ヨミ 4 段に初めて入った時点」でも数え、契約の回ごとに 1 件にする。
-- 仕様: docs/rikurozi_ops/tasks/RL42-renewal-meetings-and-expiration.md
-- 決定（2026-12-21 オーナー）: 継続 MTG は、ヨミ 4 段に初めて入った時点を「継続 MTG を行った日」として数える。
--   早巻き（継続_定期実施前）は MTG に数えない。
-- 契約の回の区切り（回の終わりのステージ）は設計役の案（オーナー未合意）。
-- 既存マイグレーションは書き換えない。

-- ヨミ 4 段（リクロジ_納品管理 21596025）を継続 MTG のステージに足す。
-- 同じ契約の回の中では、継続 MTG のステージ（52016157）とヨミ 4 段のうち、いちばん早く入った
-- 記録 1 件だけを継続 MTG にする（cs_meetings.rs）。T→D→C→B と動いても 1 件のまま。
-- 継続_定期実施前（早巻き）1281184160・継続MTG前_壁打ち済 164378760 は入れない（今までどおり）。
INSERT OR IGNORE INTO ops_cs_meeting_stage_map (stage, kind, seq) VALUES
  ('1216616080', 'renewal', NULL),
  ('1216616081', 'renewal', NULL),
  ('1216616082', 'renewal', NULL),
  ('1216616083', 'renewal', NULL);

-- 契約の回の終わりのステージ [案]。取引がこのステージに入った時点で、その契約の回を閉じる。
-- 次に継続 MTG のステージ・ヨミに入った記録は、次の回の継続 MTG になる。
-- 行を足す・消すだけで区切りを変えられる（コードに書かない）。
CREATE TABLE ops_cs_renewal_round_ends (
  stage TEXT PRIMARY KEY NOT NULL,
  label TEXT NOT NULL
) STRICT;

INSERT OR IGNORE INTO ops_cs_renewal_round_ends (stage, label) VALUES
  ('66848546', '継続済'),
  ('90598807', '解約済（充足）'),
  ('52016158', '解約済(会社方針・その他)'),
  ('52016159', '解約済(成果不足)'),
  ('1016664339', '解約済架電禁止先');
