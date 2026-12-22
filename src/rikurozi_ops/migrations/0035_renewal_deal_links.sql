-- RL45: 満了のあとに別の取引として作った継続を、元の契約の継続として数える（設定 4 行と、MTG の列 1 つ）。
-- 仕様: docs/rikurozi_ops/tasks/RL45-renewal-carry-over.md
-- 決定（2026-12-22 オーナー）: 別の取引として作った継続は、元の契約の継続として数える。
-- 結び付けの決め方（下の値）は設計役の案（オーナー未合意）。結び付けは ops_deal_links（link_type = 'renewal'）に入れる。

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('cs.renewal_deal_contract_types', '継続契約',
   '[仮] 元の契約の継続とみなす取引の契約種別（カンマ区切り。再契約は満了から間の空くものが多いので入れない）'),
  ('cs.renewal_deal_before_days', '30',
   '[仮] 継続の取引の契約開始日が、元の契約の満了日よりこの日数前までなら結び付ける（0 以上の整数）'),
  ('cs.renewal_deal_after_days', '31',
   '[仮] 継続の取引の契約開始日が、元の契約の満了日からこの日数後までなら結び付ける（0 以上の整数）'),
  ('cs.renewal_origin_last_contract_types', 'CS - その他,その他',
   '[仮] 元の契約の候補が複数あるとき、後に回す契約種別（カンマ区切り）');

-- 元の契約の案件に移した MTG の、もともとの案件（移していなければ NULL）。結び付けが消えたら、ここへ戻す。
ALTER TABLE ops_cs_meetings
  ADD COLUMN moved_from_engagement_id INTEGER REFERENCES ops_cs_engagements (engagement_id);
