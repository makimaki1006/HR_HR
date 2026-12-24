-- RL09: CS の業務の段階（チェック表と期限）（表 2 つ・初期の行）。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.5・§6.8
-- 仕様: docs/rikurozi_ops/tasks/RL09-cs-workflow-steps.md
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ、業務日 *_date は日本時間の YYYY-MM-DD。
--         すべて STRICT。外部キーは接続のたびに PRAGMA foreign_keys = ON で有効にする
--         （マイグレーションの中では変えない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。
--
-- [仮] 段階の一覧・期限の日数・担い手は、オーナーの手書きのメモ（2026-12-18 受領。CS の案件管理の流れ）を
-- 一般的な形にしたもの。読みに自信のない所はオーナーに確認中で、次は決めつけずに仮にしている。
-- 段階・期限・担い手はコードに書かず、下の表の行で持つ。業務に合わせるときは、行を変える・足す・
-- active = 0 にするだけで直せる。

-- ============================================================
-- §3.5 CS の業務の段階
-- ============================================================

-- 段階の定義（何を・誰が・いつまでに）。1 段階 ＝ 1 行。
-- scope: engagement（案件に 1 つ）/ meeting（MTG ごと）/ week（週ごと）。
-- anchor と offset_days: 期限 ＝ 起点の日付 + offset_days（暦の日数。負なら前。NULL は期限なし）。
-- auto: 自動で済みにする事実（none は人が付けるだけ）。
-- auto_arg: prep_ready の準備の種類（ops_cs_prep_kinds）。
CREATE TABLE ops_cs_step_defs (
  step_key TEXT PRIMARY KEY NOT NULL,
  seq INTEGER NOT NULL UNIQUE,
  phase TEXT NOT NULL CHECK (
    phase IN (
      'handoff', 'contract_start', 'meeting_prep', 'meeting', 'after_meeting', 'job_posting', 'operation'
    )
  ),
  label TEXT NOT NULL,
  scope TEXT NOT NULL CHECK (scope IN ('engagement', 'meeting', 'week')),
  meeting_kind TEXT CHECK (meeting_kind IS NULL OR scope = 'meeting'),
  actor TEXT NOT NULL CHECK (actor IN ('fs', 'cs', 'lead', 'external')),
  anchor TEXT NOT NULL CHECK (
    anchor IN ('received', 'contract_start', 'kickoff_held', 'meeting', 'meeting_held', 'week')
  ),
  offset_days INTEGER,
  auto TEXT NOT NULL CHECK (
    auto IN ('none', 'assigned', 'prep_ready', 'meeting_held', 'minutes_confirmed', 'followup_issued')
  ),
  auto_arg TEXT REFERENCES ops_cs_prep_kinds (kind),
  active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
  CHECK ((auto = 'prep_ready') = (auto_arg IS NOT NULL)),
  CHECK (
    (scope = 'engagement' AND anchor IN ('received', 'contract_start', 'kickoff_held'))
    OR (scope = 'meeting' AND anchor IN ('meeting', 'meeting_held'))
    OR (scope = 'week' AND anchor = 'week')
  ),
  CHECK (
    (auto <> 'assigned' OR scope = 'engagement')
    AND (auto NOT IN ('meeting_held', 'minutes_confirmed', 'followup_issued') OR scope = 'meeting')
  )
) STRICT;

-- 人が付けた記録（履歴。足すだけで書き換えない）。最新の行が今の状態。
-- scope_ref: engagement は空文字、meeting は cs_meeting_id の文字列、week はその週の月曜の業務日。
-- state: done（済み）/ skipped（対象外）/ todo（付けた記録を戻す）。
-- evidence_kind・evidence_ref: 済んだ証拠の種類と、URL か HubSpot のオブジェクト ID。本文は持たない。
CREATE TABLE ops_cs_step_marks (
  engagement_id INTEGER NOT NULL REFERENCES ops_cs_engagements (engagement_id),
  step_key TEXT NOT NULL REFERENCES ops_cs_step_defs (step_key),
  scope_ref TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('done', 'skipped', 'todo')),
  decided_by TEXT NOT NULL REFERENCES ops_members (member_id),
  decided_at TEXT NOT NULL,
  evidence_kind TEXT NOT NULL CHECK (evidence_kind IN ('none', 'url', 'hubspot_id')),
  evidence_ref TEXT,
  PRIMARY KEY (engagement_id, step_key, scope_ref, decided_at),
  CHECK ((evidence_kind = 'none') = (evidence_ref IS NULL))
) STRICT;

-- ============================================================
-- 初期の行（仕様書の表。すべて [仮]）
-- ============================================================

INSERT OR IGNORE INTO ops_cs_step_defs
  (seq, step_key, phase, label, scope, meeting_kind, actor, anchor, offset_days, auto, auto_arg) VALUES
  (10, 'assigned', 'handoff', '担当を決める', 'engagement', NULL, 'lead', 'received', 2, 'assigned', NULL),
  (20, 'handoff_job', 'handoff', '引き継ぎの材料: 求人', 'engagement', NULL, 'fs', 'received', 3, 'none', NULL),
  (30, 'handoff_plan', 'handoff', '引き継ぎの材料: プラン', 'engagement', NULL, 'fs', 'received', 3, 'prep_ready', 'plan'),
  (40, 'handoff_sheet', 'handoff', '引き継ぎの材料: 初回シート', 'engagement', NULL, 'fs', 'received', 3, 'prep_ready', 'handoff_sheet'),
  (50, 'handoff_fs_cs', 'handoff', 'FS から CS への引き継ぎ', 'engagement', NULL, 'fs', 'received', 3, 'none', NULL),
  (60, 'start_call', 'contract_start', '契約開始日の電話', 'engagement', NULL, 'cs', 'contract_start', 0, 'none', NULL),
  (70, 'start_mail', 'contract_start', '契約開始日のメール', 'engagement', NULL, 'cs', 'contract_start', 0, 'none', NULL),
  (80, 'prep_deck', 'meeting_prep', 'MTG の資料', 'meeting', NULL, 'cs', 'meeting', -1, 'prep_ready', 'mtg_deck'),
  (90, 'prep_job_draft', 'meeting_prep', '求人の初稿', 'meeting', 'kickoff', 'cs', 'meeting', -1, 'prep_ready', 'job_draft'),
  (100, 'prep_lead_review', 'meeting_prep', 'LD との壁打ち', 'meeting', 'kickoff', 'lead', 'meeting', -1, 'none', NULL),
  (110, 'prep_roleplay', 'meeting_prep', 'ロープレ', 'meeting', 'kickoff', 'cs', 'meeting', -1, 'none', NULL),
  (120, 'prep_checklist', 'meeting_prep', 'ヒアリング項目・確認項目の用意', 'meeting', 'kickoff', 'cs', 'meeting', -1, 'none', NULL),
  (130, 'handoff_cs_lead', 'meeting_prep', 'CS から LD への引き継ぎ', 'meeting', 'kickoff', 'cs', 'meeting', -1, 'none', NULL),
  (140, 'meeting_held', 'meeting', 'MTG の実施', 'meeting', NULL, 'cs', 'meeting', 0, 'meeting_held', NULL),
  (150, 'minutes', 'after_meeting', '議事の記録（社内）', 'meeting', NULL, 'cs', 'meeting_held', 1, 'minutes_confirmed', NULL),
  (160, 'report_lead', 'after_meeting', '上の担当への報告', 'meeting', NULL, 'cs', 'meeting_held', 1, 'none', NULL),
  (170, 'followups', 'after_meeting', '宿題の発行', 'meeting', NULL, 'cs', 'meeting_held', 1, 'followup_issued', NULL),
  (180, 'mail_after', 'after_meeting', '顧客へのメール（まとめ）', 'meeting', NULL, 'cs', 'meeting_held', 1, 'none', NULL),
  (190, 'hubspot_note', 'after_meeting', 'HubSpot へのメモ・項目の入力', 'meeting', NULL, 'cs', 'meeting_held', 1, 'none', NULL),
  (200, 'job_advice', 'job_posting', '初稿へのアドバイス', 'engagement', NULL, 'cs', 'kickoff_held', 3, 'none', NULL),
  (210, 'job_revise', 'job_posting', '求人の修正', 'engagement', NULL, 'cs', 'kickoff_held', 3, 'none', NULL),
  (220, 'job_proofread', 'job_posting', '校正', 'engagement', NULL, 'lead', 'kickoff_held', 4, 'none', NULL),
  (230, 'job_approve', 'job_posting', '掲載前の確認', 'engagement', NULL, 'lead', 'kickoff_held', 5, 'none', NULL),
  (240, 'job_publish', 'job_posting', '掲載', 'engagement', NULL, 'cs', 'kickoff_held', 7, 'none', NULL),
  (250, 'job_publish_notice', 'job_posting', '掲載の通知（顧客へ）', 'engagement', NULL, 'cs', 'kickoff_held', 7, 'none', NULL),
  (260, 'first_response_request', 'job_posting', '一次対応の依頼', 'engagement', NULL, 'cs', 'kickoff_held', 7, 'none', NULL),
  (270, 'weekly_review', 'operation', '週 1 の案件整理', 'week', NULL, 'cs', 'week', 4, 'none', NULL),
  (280, 'application_follow', 'operation', '応募のフォロー（週ごとの確認）', 'week', NULL, 'cs', 'week', 4, 'none', NULL);

-- 設定。
--   contract_start_property: 契約開始日を読む取引の項目の名前。RL16 で取り込みの許可リストに足すまで、
--                            RL16 より前の DB では値が入らず起点なしになる。
--   kickoff_fallback: [仮] 初回 MTG の実施が無い案件で、kickoff_held の起点と週の行の始まりを何で代えるか。
--                     none（代えない）か contract_start（契約開始日）。2026-12-18 時点で未決なので既定は代えない。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('cs_step.contract_start_property', 'contract_start_date', '契約開始日を読む取引の項目の名前'),
  ('cs_step.kickoff_fallback', 'none', '[仮] 初回 MTG の実施が無い案件で kickoff_held の起点と週の行の始まりを何で代えるか（none / contract_start）');
