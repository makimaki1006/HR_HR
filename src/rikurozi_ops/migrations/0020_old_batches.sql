-- RL26: 古いリストの回を消化の主の表から外し、その月に使った回を内訳として書き出す（設定の既定と説明）。
-- 仕様: docs/rikurozi_ops/tasks/RL26-old-batches-breakdown.md
-- 決定: docs/architecture/rikurozi-ops-jan-mock-plan.md §5 の項目 22（2026-12-19 オーナー。仮決定）
--   「外すけど、内訳としてちゃんと使ったことを書くって感じかな。」
--   締め日のある古い回も同じく外して内訳に回すのは、オーナー確認済み（2026-12-19、仮）。
--
-- 既存のマイグレーションは書き換えず、設定の行（0015 で足した 1 行）の値と説明だけを変える。
-- - 値を入れてある DB（人が UPDATE した値）は変えない。説明（note）だけ書き換える。
-- - 読み方・エラー（空か YYYY-MM-DD、行が無ければエラー）は RL20 のまま。

UPDATE ops_settings SET value = '2026-09-01'
 WHERE key = 'list_batch.export_from' AND value = '';

UPDATE ops_settings
   SET note = '[仮] batches.csv（消化の主の表）に出す回の配った日の下限（YYYY-MM-DD）。空なら外さない。外した回のうち、その月に架電した回は batches_old.csv に出す（2026-12-19 オーナー仮決定。既定の 2026-09-01 は受け渡しの期間の始まり。締め日の有無にかかわらず外すのも 2026-12-19 オーナー確認済み、仮）'
 WHERE key = 'list_batch.export_from';
