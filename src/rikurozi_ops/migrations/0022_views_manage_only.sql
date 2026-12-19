-- RL28: 見せ分けを行のある人だけにし、架電数の照合を管理向けだけにする（設定 1 行）。
-- 仕様: docs/rikurozi_ops/tasks/RL28-views-members-with-rows.md
-- 決定: docs/architecture/rikurozi-ops-jan-mock-plan.md §5 の項目 25・26（2026-12-19 オーナー、仮）。
--       ファイル名を設定で持つこと・calls_check.csv も管理向けだけにすること・
--       メンバー本人のフォルダにも入れないことは設計役の案（オーナー未合意）。
--
-- 既存のマイグレーションは書き換えず、設定の行だけ足す（INSERT OR IGNORE なので、手元で変えた値は上書きしない）。
-- 値は設定の行で持つ（コードに書かない）。行を変えれば戻せる。
-- 行が無ければ書き出し（export-views）の時点でエラーにして何も書かない。

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('views.manage_only_files', 'calls_check.csv,calls_check_days.csv',
   '[仮] export-views で all/（管理向け）にだけ置くファイルの名前（カンマ区切り）。HubSpot に記録が無い日が多い人の一覧は、まず管理向けだけに出す（2026-12-19 オーナー、仮）');
