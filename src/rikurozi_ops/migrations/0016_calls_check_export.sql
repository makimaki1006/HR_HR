-- RL22: 架電数の照合（Zoom と HubSpot の差）を人・ユニット・部署ごとに書き出す（設定 1 行）。
-- 仕様: docs/rikurozi_ops/tasks/RL22-export-calls-check.md
-- 決定: なし（設計役の案。オーナー未合意）。印を付ける最小の件数は [仮] の設定の値で持つ。
--
-- 既存のマイグレーションは書き換えず、設定の行だけ足す（INSERT OR IGNORE なので、手元で変えた値は上書きしない）。
-- 値は設定の行で持つ（コードに書かない）。行を変えれば戻せる。

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('calls_check.min_calls', '20',
   '[仮] 照合の印を付ける最小の件数（日 × 人の Zoom か HubSpot の件数がこれ以上の日だけ印を付ける）。ops-check の --min-calls の既定と同じ値（2026-12-19 設計役の案）');
