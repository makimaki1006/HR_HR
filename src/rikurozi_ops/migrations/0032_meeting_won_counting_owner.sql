-- RL39b: 商談・成約・ヨミの数え方の細かい点（2026-12-21 オーナー決定「全部おすすめどおり」）。
-- 仕様: docs/rikurozi_ops/tasks/RL39-meeting-won-counting.md
--
-- 既存のマイグレーション（0029）は書き換えない。ここでは設定の行と説明だけを直す。ビューは変えない。
-- 設定の値は、0029 の既定のままの DB だけを書き換える（手で変えた値は残す）。
-- 説明（設定の note・指標の説明）も、値が新しい既定になっている DB だけを書き換える（値と説明を食い違わせない）。
-- 出来事（ヨミ・商談）は derive-events を流し直すまで前の数え方のまま。成約はビューなのですぐ効く。
--
-- (2) 契約種別の頭に「FS - 」が付いた再契約も、再契約として FS の成約から外す。
UPDATE ops_settings
   SET value = '継続契約,再契約,FS - 再契約'
 WHERE key = 'funnel.fs_renewal_contract_types' AND value = '継続契約,再契約';

UPDATE ops_settings
   SET note = 'FS の成約から外し、won_renewal.csv に別に出す契約種別（カンマ区切り。取引の値と設定の値の両方から半角の空白を除いて、どれかと完全に同じなら外す。空なら外さない）。2026-12-21 オーナー決定（継続契約・再契約を外す。頭に「FS - 」の付いた再契約も外す）'
 WHERE key = 'funnel.fs_renewal_contract_types' AND value = '継続契約,再契約,FS - 再契約';

-- (3) ヨミや受注の段で直接作った取引のヨミも外す（商談・成約と同じ扱い）。
UPDATE ops_settings
   SET value = 'meeting_held,yomi,won'
 WHERE key = 'funnel.skip_created_stage' AND value = 'meeting_held,won';

UPDATE ops_settings
   SET note = '取引を作ったときの最初の段（作成時刻から 60 秒以内の最初の記録。60 秒は決まった値）から作らない出来事の種類（カンマ区切り。空なら外さない）。2026-12-21 オーナー決定（ヨミや受注の段で直接作った取引は商談・ヨミ・成約に数えない）'
 WHERE key = 'funnel.skip_created_stage' AND value = 'meeting_held,yomi,won';

-- (1)(5) 商談は段の外から入った記録だけ・月ごとに 1 件。商談済リードからアポを通らずに戻った再商談も数える。
UPDATE ops_settings
   SET note = '商談の数え方。entry_month は商談の段の外から入った記録だけを数え、同じ取引の同じ月（日本時間）は 1 件（再商談を数える）。商談済リード・新 商談実施済リードから商談パイプラインへ戻った記録も段の外からとみなす。rule は決まりの表の once_per のまま（1 取引 1 件）。2026-12-21 オーナー決定'
 WHERE key = 'funnel.meeting_held_count' AND value = 'entry_month';

UPDATE ops_metric_definitions
   SET note = COALESCE(note || '。', '') || '商談済リード・新 商談実施済リードからアポを通らずに商談パイプラインへ戻った取引も、戻った月に再商談として数える（2026-12-21 オーナー決定）'
 WHERE metric = 'meetings_held' AND valid_to_month IS NULL
   AND EXISTS (SELECT 1 FROM ops_settings WHERE key = 'funnel.meeting_held_count' AND value = 'entry_month');

UPDATE ops_metric_definitions
   SET note = COALESCE(note || '。', '') || '頭に「FS - 」の付いた再契約も数えず、won_renewal.csv に出す（2026-12-21 オーナー決定）'
 WHERE metric = 'won' AND valid_to_month IS NULL
   AND EXISTS (SELECT 1 FROM ops_settings WHERE key = 'funnel.fs_renewal_contract_types' AND value = '継続契約,再契約,FS - 再契約');

UPDATE ops_metric_definitions
   SET note = COALESCE(note || '。', '') || 'ヨミの段で作った取引の、作ったときの段のヨミは数えない（2026-12-21 オーナー決定）'
 WHERE metric = 'yomi' AND valid_to_month IS NULL
   AND EXISTS (SELECT 1 FROM ops_settings WHERE key = 'funnel.skip_created_stage' AND value = 'meeting_held,yomi,won');
