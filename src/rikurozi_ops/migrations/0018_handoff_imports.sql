-- RL24: 取り込んだ受け渡しの期間を残す台帳（抜けの検出と、同じ受け渡しの取り違えの検出）。
-- 仕様: docs/rikurozi_ops/tasks/RL24-run-daily.md
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §4.3「受け渡しのたびに足す」
--   （設計役の案。オーナー未合意）
--
-- 既存のマイグレーションは書き換えず、表を 1 つ足す。
-- 決まり: 時刻 *_at は UTC の ISO 8601、since / until は日本時間の日付 YYYY-MM-DD。

-- 1 回の `run-daily` で取り込んだ受け渡し 1 つにつき 1 行（HubSpot と Zoom Phone で別々の行）。
-- - 主キーは (source, since, until, fetched_at)。同じ期間でも出し直すと fetched_at が変わるので、
--   同じファイルをもう一度流しても同じ行になる（何度流しても増えない）。
-- - manifest_sha256 は manifest.json の SHA-256。期間と fetched_at が同じで中身だけ違う
--   （直して出し直したのに fetched_at を変えなかった）ときに気づくための列。
-- - imported_at は取り込みを終えた時刻（run-daily の now）。
CREATE TABLE ops_handoff_imports (
  source TEXT NOT NULL CHECK (source IN ('hubspot', 'zoom_phone')),
  since TEXT NOT NULL,          -- manifest.json の since（YYYY-MM-DD）
  until TEXT NOT NULL,          -- manifest.json の until（YYYY-MM-DD）
  fetched_at TEXT NOT NULL,     -- manifest.json の fetched_at
  manifest_sha256 TEXT NOT NULL,
  imported_at TEXT NOT NULL,    -- 取り込みを終えた時刻（UTC の ISO 8601）
  PRIMARY KEY (source, since, until, fetched_at),
  CHECK (since <= until)
) STRICT;
