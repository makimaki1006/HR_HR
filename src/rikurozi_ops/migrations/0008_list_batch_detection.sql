-- RL08: 配布の回を取引担当の付け替えの履歴から作る（設定の初期の行だけ。表は増やさない）。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.1（ops_settings）・§6.7
-- 仕様: docs/rikurozi_ops/tasks/RL08-list-batches-from-owner-history.md
-- 決まり: しきい値・既定値はコードに書かず ops_settings から読む。初期値は INSERT OR IGNORE で入れる
--         （手元で変えた値は、後のマイグレーションで上書きされない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。

-- [仮] の値は、実データを見てオーナーと決める（仕様書「やらないこと」）。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('list_batch.min_deals', '10',
   '[仮] 同じ日・同じ人・同じリストの付け替えがこの件数以上なら配布の回とみなす。実データを見て決め直す'),
  ('list_batch.pipelines', 'default,753186575',
   '[仮] 配布の対象にするパイプライン（, 区切り）。需要待ちのパイプラインの ID は本番の設定で足す');
