-- RL38: 業務フローのレビューで決まった 1 月の絞り込み（貼る範囲・比べる値・CS の期限・アポの数え方）。
-- 仕様: docs/rikurozi_ops/tasks/RL38-jan-scope-narrowing.md
-- 決定: 2026-12-21 オーナー決定（レビューの §5 を「全部おすすめどおり」）。
--       docs/architecture/rikurozi-ops-jan-mock-plan.md §5 の項目 36〜41。
--       設定の名前と値・表の名前と列は設計役の案（オーナー未合意）。
--
-- 既存のマイグレーションは書き換えない。仕組みは消さず、設定の行で切り替える（行を変えれば今までの作りに戻る）。
-- 行が無い・形が違うときは書き出しの時点でエラーにして何も書かない。

-- 1. メンバーのフォルダ（export-views の members/<member_id>/）を作るか。1 月は作らない。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('views.member_folders', '0',
   '[仮] export-views でメンバーのフォルダ（members/<member_id>/）を作るか。1 で作る・0 で作らない（index.csv にもメンバーの行を出さない）。1 月は管理用とユニット長用だけを貼る（2026-12-21 オーナー決定。設定の名前は設計役の案）');

-- 2. 比べる値（RL35）を既定で止める。0025 の既定（1）のままの DB だけ 0 にする（手で変えた値は上書きしない）。
UPDATE ops_settings
   SET value = '0',
       note = '[仮] export-pace でメンバーの比べる値（部署の中央の値と上位 4 分の 1 の値、名前なし）を出すか。1 で出す・0 で出さない。部署分けの表（benchmark-departments）が入るまで 0（2026-12-21 オーナー決定）'
 WHERE key = 'benchmark.enabled' AND value = '1';

-- 3. 比べる値の部署をどこから取るか。table は部署分けの表、org は所属のユニットの部署（RL35 の作り）。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('benchmark.department_source', 'table',
   '[仮] 比べる値の部署をどこから取るか。table は部署分けの表（ops_benchmark_departments。表に無い人は比べる相手に入れない）、org は所属のユニットの部署（RL35 の作り）。2026-12-21 オーナー決定（管理が FS・BPO・CS の 3 区分の表を作る）。設定の名前は設計役の案');

-- 4. CS の段の期限・期限切れの印を export-cs に出すか。1 月は出さない。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('cs_export.step_deadlines', '0',
   '[仮] export-cs で段の期限・期限切れ・準備・議事・宿題の列と cs_steps.csv を出すか。1 で出す（RL33 の作り）・0 で出さない（割り振り・初回 MTG・MTG の数だけ）。2026-12-21 オーナー決定（1 月は出さない）。設定の名前は設計役の案');

-- 5. 部署分けの表（管理が作る FS・BPO・CS の 3 区分）。比べる値の部署にだけ使う。
--    予実のビュー・ユニットの部署は変えない。取り込み（benchmark-departments）は表を丸ごと入れ替える。
CREATE TABLE ops_benchmark_departments (
  member_id TEXT PRIMARY KEY NOT NULL REFERENCES ops_members (member_id),
  department TEXT NOT NULL CHECK (department IN ('fs', 'bpo', 'cs')),
  imported_at TEXT NOT NULL
) STRICT;

-- 6. アポの数え方の説明（2026-12-21 オーナー決定: 今のまま入った回ごとに数え、説明に書く）。
UPDATE ops_metric_definitions
   SET note = COALESCE(note || '。', '') || '入った回ごとに数える。BPO のアポのステージと FS のアポのステージに別の日に入った取引は、BPO と FS の両方に 1 件ずつ出ることがある（2026-12-21 オーナー決定。同じ日なら 1 件）'
 WHERE metric = 'appointments' AND valid_to_month IS NULL;
