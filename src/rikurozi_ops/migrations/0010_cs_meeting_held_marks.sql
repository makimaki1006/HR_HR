-- RL06a: 人が MTG を「実施した」と付けた記録（表 1 つ）。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.5
-- 決定: docs/architecture/rikurozi-ops-jan-mock-plan.md §4.1（RL06 の直し）
-- 仕様: docs/rikurozi_ops/tasks/RL06a-meeting-held-mark.md
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ、業務日 *_date は日本時間の YYYY-MM-DD。
--         すべて STRICT。外部キーは接続のたびに PRAGMA foreign_keys = ON で有効にする
--         （マイグレーションの中では変えない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。
--
-- 納品管理のステージを通らない受注でも初回 MTG の実施が分かるように、人が「実施した」と付ける。
-- 付けた実施の時刻は ops_cs_meetings の held_at・held_date に入り（人の時刻を正とする）、
-- 後からステージの記録が来たら held_source_key だけをこの行に結び付ける（同じ MTG を 2 行にしない）。
-- 実施の記録の取り消し・書き換えはしない（要るときは別のタスク）。

CREATE TABLE ops_cs_meeting_held_marks (
  cs_meeting_id INTEGER PRIMARY KEY REFERENCES ops_cs_meetings (cs_meeting_id),
  member_id TEXT NOT NULL REFERENCES ops_members (member_id),
  held_at TEXT NOT NULL,
  marked_at TEXT NOT NULL
) STRICT;
