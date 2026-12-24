-- RL06: CS の MTG・準備・議事データ・宿題タスク（表 6 つ・初期の行・ビュー 1 本）。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.5・§6.8
-- 仕様: docs/rikurozi_ops/tasks/RL06-cs-meeting-minutes-followups.md
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ、業務日 *_date は日本時間の YYYY-MM-DD。
--         すべて STRICT。外部キーは接続のたびに PRAGMA foreign_keys = ON で有効にする
--         （マイグレーションの中では変えない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。
--
-- 議事と宿題の本番の置き場所は HubSpot のメモ・タスクを第一候補にする（設計 §3.5）[案]。
-- モック版は下の表に下書きとして持つ（HubSpot には書かない）。
-- 準備の種類（ops_cs_prep_kinds）と MTG のステージの対応（ops_cs_meeting_stage_map）は
-- 表の行で持つ。種類・ステージを足すときは行を足すだけ（コードに書かない）。
-- 準備（MTG 資料・初稿、引き継ぎの材料）は中身を持たず、既存の成果物（求人の自動作成の実行・
-- 報告書のスライド・URL）を参照するだけ。

-- ============================================================
-- §3.5 MTG
-- ============================================================

-- MTG 1 回 ＝ 1 行。人が先に入れた予定（source = 'manual'）の行に、実施の記録が来たら
-- 同じ行へ held_at・held_date・held_source_key を入れる（予定に付けた準備が実施の MTG に残る）。
-- held_source_key は「予定の行に入れた実施の記録のキー」で、同じ記録を 2 度使わないためのもの。
-- source は 'hubspot'（ステージの記録から作った行）と 'manual'（人が入れた予定）だけ
-- （PR #612 のレビューで、ほかの表の source 列と揃えるため CHECK を足した）。
CREATE TABLE ops_cs_meetings (
  cs_meeting_id INTEGER PRIMARY KEY,
  engagement_id INTEGER NOT NULL REFERENCES ops_cs_engagements (engagement_id),
  kind TEXT NOT NULL CHECK (kind IN ('kickoff', 'regular', 'renewal', 'other')),
  seq INTEGER,
  scheduled_at TEXT,
  held_at TEXT,
  held_date TEXT,
  source TEXT NOT NULL CHECK (source IN ('hubspot', 'manual')),
  source_key TEXT NOT NULL,
  held_source_key TEXT UNIQUE,
  UNIQUE (source, source_key)
) STRICT;

-- ============================================================
-- §3.5 準備（案件進行方法出し・引き継ぎの材料）
-- ============================================================

-- 準備の種類。行を足せば種類が増える（CHECK にしない）。
CREATE TABLE ops_cs_prep_kinds (
  kind TEXT PRIMARY KEY NOT NULL,
  label TEXT NOT NULL
) STRICT;

-- 準備 1 件 ＝ 1 行。中身は持たず、既存の成果物を external_kind・external_ref で参照する。
-- 1 行の決まりは下の式の UNIQUE INDEX（cs_meeting_id が NULL でも 1 行。
-- 普通の UNIQUE は NULL どうしを別とみなすので使わない）。
CREATE TABLE ops_cs_prep_items (
  prep_id INTEGER PRIMARY KEY,
  engagement_id INTEGER NOT NULL REFERENCES ops_cs_engagements (engagement_id),
  cs_meeting_id INTEGER REFERENCES ops_cs_meetings (cs_meeting_id),
  kind TEXT NOT NULL REFERENCES ops_cs_prep_kinds (kind),
  status TEXT NOT NULL CHECK (status IN ('not_started', 'drafting', 'ready', 'used')),
  external_kind TEXT NOT NULL CHECK (
    external_kind IN ('jobgen_auto_run', 'report_slides', 'url', 'none')
  ),
  external_ref TEXT,
  updated_at TEXT NOT NULL,
  updated_by TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX ops_cs_prep_items_one
  ON ops_cs_prep_items (engagement_id, COALESCE(cs_meeting_id, 0), kind);

-- ============================================================
-- §3.5 議事データ（社内向け）
-- ============================================================

-- MTG 1 回 ＝ 1 行。produced_by は作った人（auto:vN か member_id）、confirmed_by・confirmed_at は
-- 確定した人と時刻。確定したものは書き換えない。
CREATE TABLE ops_cs_minutes (
  cs_meeting_id INTEGER PRIMARY KEY REFERENCES ops_cs_meetings (cs_meeting_id),
  summary TEXT NOT NULL,
  decisions TEXT NOT NULL,
  risks TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('draft', 'confirmed')),
  produced_by TEXT NOT NULL,
  confirmed_by TEXT,
  confirmed_at TEXT,
  updated_at TEXT NOT NULL,
  hubspot_note_id TEXT
) STRICT;

-- ============================================================
-- §3.5 宿題（修正）タスク（対顧客）
-- ============================================================

-- 宿題 1 件 ＝ 1 行。party は customer（顧客にお願いすること）/ us（こちらが直すこと）。
CREATE TABLE ops_cs_followup_tasks (
  task_id INTEGER PRIMARY KEY,
  cs_meeting_id INTEGER NOT NULL REFERENCES ops_cs_meetings (cs_meeting_id),
  engagement_id INTEGER NOT NULL REFERENCES ops_cs_engagements (engagement_id),
  party TEXT NOT NULL CHECK (party IN ('customer', 'us')),
  title TEXT NOT NULL,
  detail TEXT NOT NULL,
  due_date TEXT,
  status TEXT NOT NULL CHECK (status IN ('draft', 'issued', 'done', 'cancelled')),
  issued_at TEXT,
  closed_at TEXT,
  hubspot_task_id TEXT,
  source_key TEXT NOT NULL UNIQUE
) STRICT;

-- ============================================================
-- §6.8 MTG 実施のステージの対応
-- ============================================================

-- 納品管理のステージ → MTG の種類と回。実施の記録（ops_deal_stage_history）から MTG を作るときに使う。
-- 定期 3 回目以降のステージ ID は確かめていない（オーナーとの確認のあと別のタスクで足す）。
CREATE TABLE ops_cs_meeting_stage_map (
  stage TEXT PRIMARY KEY NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('kickoff', 'regular', 'renewal', 'other')),
  seq INTEGER
) STRICT;

-- ============================================================
-- 初期の行
-- ============================================================

-- 準備の種類。handoff_sheet・plan は 2026-12-18 のオーナーのメモ「引き継ぎ準備（求人、プラン、初回シート）」
-- から置いた [仮]。RL09 の段階が使う。
INSERT OR IGNORE INTO ops_cs_prep_kinds (kind, label) VALUES
  ('mtg_deck', 'MTG の資料'),
  ('job_draft', '求人の初稿'),
  ('handoff_sheet', '初回シート（引き継ぎの材料）[仮]'),
  ('plan', 'プラン（契約の内容の整理。引き継ぎの材料）[仮]');

-- MTG 実施のステージ [案、設計 §6.8]。52016153（運用MTG実施前）は実施前なので入れない。
INSERT OR IGNORE INTO ops_cs_meeting_stage_map (stage, kind, seq) VALUES
  ('52016154', 'kickoff', NULL),
  ('52016156', 'regular', 1),
  ('121846961', 'regular', 2),
  ('52016157', 'renewal', NULL);

-- ============================================================
-- §4 ビュー: 未完了の宿題（設計 §4）
-- ============================================================

-- 期限切れかどうかは見る日が要るので、ここでは status だけを見る（期限切れの印は Rust で付ける）。
CREATE VIEW ops_v_cs_open_followups AS
SELECT
  t.task_id AS task_id,
  t.engagement_id AS engagement_id,
  t.cs_meeting_id AS cs_meeting_id,
  t.party AS party,
  t.title AS title,
  t.due_date AS due_date,
  t.status AS status,
  t.issued_at AS issued_at
FROM ops_cs_followup_tasks t
WHERE t.status IN ('draft', 'issued');
