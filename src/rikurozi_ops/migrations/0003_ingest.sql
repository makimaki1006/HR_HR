-- RL03: ファイルからの取り込み（raw → core、異常・再送の扱い）。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.2〜§3.4
-- 仕様: docs/rikurozi_ops/tasks/RL03-file-ingest.md
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ（source_updated_at だけマイクロ秒まで
--         YYYY-MM-DDTHH:MM:SS.ffffffZ）。すべて STRICT。外部キーは接続のたびに
--         PRAGMA foreign_keys = ON で有効にする（マイグレーションの中では変えない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。

-- ============================================================
-- 取り込みの回と、行ごとの理由コード
-- ============================================================

-- 1 回の取り込み。件数は「その回に読んだ行の最後の状態」で数える。
CREATE TABLE ops_ingest_runs (
  run_id INTEGER PRIMARY KEY,
  file_name TEXT NOT NULL,
  started_at TEXT NOT NULL,
  finished_at TEXT,
  lines_total INTEGER NOT NULL DEFAULT 0,
  applied INTEGER NOT NULL DEFAULT 0,
  rejected INTEGER NOT NULL DEFAULT 0,
  pending_ref INTEGER NOT NULL DEFAULT 0,
  stale INTEGER NOT NULL DEFAULT 0,
  errors INTEGER NOT NULL DEFAULT 0
) STRICT;

-- 読めなかった行・不正な行の理由。行の中身は書かない（行の番号と理由コードだけ）。
CREATE TABLE ops_ingest_errors (
  run_id INTEGER NOT NULL REFERENCES ops_ingest_runs (run_id),
  line_no INTEGER NOT NULL,
  error_code TEXT NOT NULL,
  PRIMARY KEY (run_id, line_no)
) STRICT;

-- ============================================================
-- raw から core をたどる表
-- ============================================================

-- core_key は主キーの値を `|` でつないだ文字列
-- （例: ops_deals なら `12`、ops_deal_roles なら `12|owner|2027-01-10T00:00:00Z`）。
CREATE TABLE ops_raw_links (
  raw_id INTEGER NOT NULL REFERENCES ops_raw_records (raw_id),
  core_table TEXT NOT NULL CHECK (
    core_table IN (
      'ops_companies',
      'ops_deals',
      'ops_deal_stage_history',
      'ops_deal_roles',
      'ops_deal_links',
      'ops_deal_properties',
      'ops_deal_property_history',
      'ops_activities'
    )
  ),
  core_key TEXT NOT NULL,
  PRIMARY KEY (raw_id, core_table, core_key)
) STRICT;

-- ============================================================
-- 取引の項目（許可した名前だけ）
-- ============================================================

-- 取引の項目のうち許可した名前の今の値。
CREATE TABLE ops_deal_properties (
  deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  name TEXT NOT NULL,
  value TEXT,
  PRIMARY KEY (deal_id, name)
) STRICT;

-- 許可した名前の変更履歴（足すだけで消さない）。
CREATE TABLE ops_deal_property_history (
  deal_id INTEGER NOT NULL REFERENCES ops_deals (deal_id),
  name TEXT NOT NULL,
  value TEXT,
  changed_at TEXT NOT NULL,
  PRIMARY KEY (deal_id, name, changed_at)
) STRICT;

-- ============================================================
-- 参照待ちの版（記録ごとに 1 つ）
-- ============================================================

-- 受理した版がある記録に来た、参照先がまだ無い新しい版（設計 §3.2、PR #602 レビュー 必-2）。
-- payload_json は部分の更新を重ねたもの。参照先が来たら、受理した版より新しいときだけ反映して raw を置き換える。
CREATE TABLE ops_raw_pending (
  raw_id INTEGER PRIMARY KEY REFERENCES ops_raw_records (raw_id),
  payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
  source_updated_at TEXT,
  error_code TEXT NOT NULL CHECK (error_code IN ('missing_deal', 'missing_company')),
  first_run_id INTEGER NOT NULL REFERENCES ops_ingest_runs (run_id),
  fetched_at TEXT NOT NULL
) STRICT;
