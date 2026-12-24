-- RL20: batches.csv に配った相手とリストの列を足し、データの無い時期の回を外せるようにする（設定 1 行）。
-- 仕様: docs/rikurozi_ops/tasks/RL20-batches-csv-member-and-data-from.md
-- 決定: なし（設計役の案。オーナー未合意）。外す日は [仮] の設定の値で持ち、既定は「外さない」。
--
-- 既存のマイグレーションは書き換えず、設定の行だけ足す（INSERT OR IGNORE なので、手元で変えた値は上書きしない）。
-- 値は設定の行で持つ（コードに書かない）。行を変えれば戻せる。

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('list_batch.export_from', '',
   '[仮] batches.csv に出す回の配った日の下限（YYYY-MM-DD）。空なら外さない。受け渡しの期間の始まりを入れると、架電のデータが無い時期に配った回を外せる。外すかはオーナーに確認中（2026-12-19 設計役の案）');
