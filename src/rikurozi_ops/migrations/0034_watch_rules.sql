-- RL44: 業務の決まりの見張り（R1〜R26 の 19 個）の設定と、ユニット長の FB の記録の表。
-- 仕様: docs/rikurozi_ops/tasks/RL44-watch-rules.md
-- 決定: 見張り 19 個（場面・向け先・元のデータ）は 2026-12-22 オーナー決定（暫定）。
--       日数・割合の境目の既定・FB の記録の列・向け先の分け方は設計役の判断（オーナー未合意）。
--
-- 既存のマイグレーションは書き換えず、設定の行と表を足すだけ（INSERT OR IGNORE なので、手元で変えた値は上書きしない）。
-- 値は設定の行で持つ（コードに書かない）。行が無い・形が違うときは書き出し（export-watch）の時点でエラーにして何も書かない。

INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('watch.recent_days', '90',
   '[仮] 取引・案件の見張りで見る範囲（起点の日が見る日からこの日数より前のものは見ない。0 以上の整数。設計役の判断）'),
  ('watch.r1_grace_business_days', '0',
   '[仮] R1: 商談日の翌営業日から数えてこの営業日数を超えてもアポ日確定のままなら印（0 なら商談日の翌営業日から印）'),
  ('watch.r2_limit_business_days', '2',
   '[仮] R2: 1次チェック待ちに入ってからこの営業日数を超えたら印（2026-12-22 オーナー決定の 2 営業日）'),
  ('watch.r3_limit_business_days', '1',
   '[仮] R3: 成約（CS の受付）からこの営業日数を超えても CS の担当が空なら印（オーナー決定の 1 営業日）'),
  ('watch.r4_recent_days', '30',
   '[仮] R4: 配った日が見る日からこの日数以内の回を見る（設計役の判断）'),
  ('watch.r4_batch_age_business_days', '5',
   '[仮] R4: 配ってからこの営業日数を超えた回だけ消化の割合を見る（設計役の判断）'),
  ('watch.r4_min_consumption_pct', '50',
   '[仮] R4: 消化の割合（架電した取引 ÷ 配った取引、%）がこれより小さい回に印（設計役の判断）'),
  ('watch.r6_grace_business_days', '1',
   '[仮] R6: アポ日確定に入ってからこの営業日数を超えても担当が BPO のままなら印（設計役の判断）'),
  ('watch.r8_limit_business_days', '3',
   '[仮] R8: 契約開始日を 1 営業日目として、この営業日目を過ぎても初回 MTG が無ければ印（オーナー決定の 3 営業日目）'),
  ('watch.r8_schedule_property', '',
   '[仮] R8: 取引の「初回 MTG の予定日」の HubSpot の内部名。項目ができたら受け渡しの extra_deal_properties と一緒に入れる（空の間は予定日を見ない）'),
  ('watch.r10_ai_ok_property', '',
   '[仮] R10: 求人の「AI の OK の日」の HubSpot の内部名。求人は受け渡しに無いので、入れても受け渡しが届くまでデータ待ち'),
  ('watch.r11_first_response_property', '',
   '[仮] R11: 応募の「一次対応の記録」の HubSpot の内部名。応募は受け渡しに無いので、入れても受け渡しが届くまでデータ待ち'),
  ('watch.r12_due_days', '60',
   '[仮] R12: 満了日のこの日数前を過ぎたら継続 MTG を見る（RL42 の案の 60 日）'),
  ('watch.r12_window_days', '180',
   '[仮] R12: 満了日のこの日数前から見る日までに継続 MTG が 1 件も無ければ印（RL42 の案の 180 日）'),
  ('watch.r13_limit_business_days', '5',
   '[仮] R13: キャンセル発生からこの営業日数を超えてもキャンセル計上済に進んでいなければ印（オーナー決定の 5 営業日）'),
  ('watch.r14_min_gap', '20',
   '[仮] R14: 見る日の Zoom の発信数と HubSpot の通話の数の差がこの件数以上の人に印（オーナー決定の 20 件）'),
  ('watch.r15_window_days', '7',
   '[仮] R15: 見る日までのこの日数の録画で、結び付けの保留の割合を見る（毎週）'),
  ('watch.r15_max_pending_pct', '20',
   '[仮] R15: 保留の割合（%）がこれより大きいユニットに印（設計役の判断）'),
  ('watch.r15_min_segments', '5',
   '[仮] R15: 録画の区切りがこの数より少ないユニットは見ない（設計役の判断）'),
  ('watch.r16_due_days', '90',
   '[仮] R16: 満了日のこの日数前を過ぎて CS 提案内容メモが空なら印（オーナー決定の 90 日）'),
  ('watch.r24_upcoming_days', '7',
   '[仮] R24: 見る日からこの日数以内の商談を見る（設計役の判断）'),
  ('watch.r24_attend_property', '',
   '[仮] R24: 取引の「同席が決まった」の HubSpot の内部名。空の間は同席推奨の商談をすべて出す（一部だけ判定）');

-- R18: ユニット長の声かけ・1on1・FB の記録（1 行 1 件。シートの入力のタブを CSV にして feedback-import で入れる）。
-- 流すたびに表を丸ごと入れ替える（シートが正）。issue・next_action は手元にだけ置く（書き出しは管理向けだけ）。
CREATE TABLE ops_unit_feedback_records (
  record_no INTEGER PRIMARY KEY,
  day TEXT NOT NULL,
  target_member_id TEXT NOT NULL REFERENCES ops_members (member_id),
  issue TEXT NOT NULL,
  next_action TEXT NOT NULL
) STRICT;

CREATE INDEX ops_unit_feedback_records_day ON ops_unit_feedback_records (day);
