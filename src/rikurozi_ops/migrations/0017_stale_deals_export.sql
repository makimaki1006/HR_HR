-- RL23: ステータスの更新漏れの候補の書き出し（設定 2 行）。
-- 仕様: docs/rikurozi_ops/tasks/RL23-export-stale-deals.md
-- 決定: docs/architecture/rikurozi-ops-jan-mock-plan.md §1.1（ユニット長・MGR に見せる「ステータスの更新の漏れの候補」）。
--       候補の決まりと日数は設計役の案（オーナー未合意）。
--
-- 既存のマイグレーションは書き換えず、設定の行だけ足す（INSERT OR IGNORE なので、手元で変えた値は上書きしない）。
-- 値は設定の行で持つ（コードに書かない）。行を変えれば戻せる。
-- どちらも行が無い・形が違う（0 以上の整数でない）ときは、書き出しの時点でエラーにして何も書かない。

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('stale.meeting_grace_days', '2',
   '[仮] 商談予定日の何日後までに商談の結果が付かなければ候補にするか（2026-12-19 設計役の案）'),
  ('stale.no_date_days', '14',
   '[仮] 商談予定日の無いアポを、アポのステージに入って何日たったら候補にするか（2026-12-19 設計役の案）');
