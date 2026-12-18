-- RL10: 組織の対応表・月の目標・暦を表（CSV）から取り込む。
-- 仕様: docs/rikurozi_ops/tasks/RL10-org-import.md
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.1（組織・暦・指標）
-- 決まり: すべて STRICT。外部キーは接続のたびに PRAGMA foreign_keys = ON で有効にする
--         （マイグレーションの中では変えない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。

-- ============================================================
-- 対応表に入れないと明示した担当・ユーザー
-- ============================================================

-- リストの置き場・他部署・共用のアカウントなど、人に結ばない担当・ユーザーを置く。
-- 対応表（ops_member_identities）には入れず、RL08 は対応表に無い担当を数えない。
-- reason: pool＝リストの置き場、other_department＝他部署、shared＝共用のアカウント、other＝ほか。
CREATE TABLE ops_identity_exclusions (
  source TEXT NOT NULL CHECK (source IN ('hubspot_owner', 'zoom_phone_user')),
  external_id TEXT NOT NULL,
  reason TEXT NOT NULL CHECK (reason IN ('pool', 'other_department', 'shared', 'other')),
  PRIMARY KEY (source, external_id)
) STRICT;
