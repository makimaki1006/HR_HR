-- RL40: 録画と会議の案内の受け渡しを取り込んだ台帳。
-- 仕様: docs/rikurozi_ops/tasks/RL40-meeting-handoff-import.md
--
-- 既存の ops_handoff_imports（RL24）は source の CHECK が hubspot / zoom_phone だけなので、
-- 書き換えずに同じ形の表を 1 つ足す（設計役の案、オーナー未合意）。
-- 主キーは (source, since, until, fetched_at)。同じ受け渡しをもう一度流しても増えない。
-- manifest_sha256 は manifest.json の SHA-256。期間と fetched_at が同じで中身だけ違うときに止めるための列。
CREATE TABLE ops_meeting_handoff_imports (
  source TEXT NOT NULL CHECK (source IN ('zoom_meeting', 'hubspot_invitation')),
  since TEXT NOT NULL,
  until TEXT NOT NULL,
  fetched_at TEXT NOT NULL,
  manifest_sha256 TEXT NOT NULL,
  imported_at TEXT NOT NULL,
  PRIMARY KEY (source, since, until, fetched_at),
  CHECK (since <= until)
) STRICT;

-- 結び付けの判定に使う取引名（🔒）。2026-12-21 オーナー決定: 取引名は受け渡しに入れてよいが、
-- 手元の DB にだけ置き、結び付けの判定（RL07 の link.rs が社名を切り出す元）にだけ使う。
-- 書き出し・シート・ログ・エラーの文には出さない。ops_deals.name（受け渡しでは deal-<ID>）は書き換えない
-- （HubSpot の取り込みが取引の版ごとに name を入れ直すため、別の表に置く）。
CREATE TABLE ops_meeting_deal_names (
  deal_id INTEGER PRIMARY KEY REFERENCES ops_deals (deal_id),
  name TEXT NOT NULL
) STRICT;
