-- RL35: 予実の遅れの印と、メンバーが自分の数と比べる値（設定 4 行）。
-- 仕様: docs/rikurozi_ops/tasks/RL35-pace-alerts-and-benchmarks.md
-- 決定: 予実の遅れの印とメンバーの比べる値を書き出すことはタスクの依頼（設計役）。
--       メンバーの比べる値は docs/architecture/rikurozi-ops-jan-mock-plan.md §5 の項目 6
--       （メンバーは自分の数だけ）を広げる。設計役の案（オーナー未合意、名前は出さない）。
--       判定する指標・比べる値の指標・人数の下限の既定も設計役の案（オーナー未合意）。
--
-- 既存のマイグレーションは書き換えず、設定の行だけ足す（INSERT OR IGNORE なので、手元で変えた値は上書きしない）。
-- 値は設定の行で持つ（コードに書かない）。行を変えれば戻せる。比べる値は benchmark.enabled を '0' にすれば止まる。
-- 行が無い・形が違うときは書き出し（export-pace）の時点でエラーにして何も書かない。

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('pace.alert_metrics', 'calls,connected_calls,contacts,decision_maker_contacts,appointments,meetings_held,yomi,won',
   '[仮] export-pace で予実の遅れを判定する指標（カンマ区切り）。失注は多いほど悪いので入れない（設計役の案、オーナー未合意）'),
  ('benchmark.enabled', '1',
   '[仮] export-pace でメンバーの比べる値（部署の中央の値と上位 4 分の 1 の値、名前なし）を出すか。1 で出す・0 で出さない（設計役の案、オーナー未合意）'),
  ('benchmark.metrics', 'calls,connected_calls,contacts,decision_maker_contacts,appointments,meetings_held,yomi,won',
   '[仮] export-pace で比べる値を出す指標（カンマ区切り。設計役の案、オーナー未合意）'),
  ('benchmark.min_peers', '5',
   '[仮] 比べる相手がこの人数より少なければ比べる値を出さない（5 以上の整数。5 より小さい値は書き出しでエラー。4 人以下だと中央の値・上位 4 分の 1 の値と自分の数からほかの人の数が計算で分かるため。設計役の案、オーナー未合意）');
