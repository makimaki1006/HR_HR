-- RL05: CS の案件・案件分類・割り振り（表 7 つ・初期の行・ビュー 1 本）。
-- 設計: docs/architecture/rikurozi-ops-data-foundation.md §3.5・§6.8
-- 仕様: docs/rikurozi_ops/tasks/RL05-cs-engagement-classification-assignment.md
-- 決まり: 時刻 *_at は UTC の YYYY-MM-DDTHH:MM:SSZ、業務日 *_date は日本時間の YYYY-MM-DD。
--         すべて STRICT。外部キーは接続のたびに PRAGMA foreign_keys = ON で有効にする
--         （マイグレーションの中では変えない）。
-- 既存マイグレーションは書き換えない。直すときは新しい番号のファイルを足す。
--
-- [仮・一般論] 進め方の型の値と決まり、割り振りの候補の決め方は、採用コンサルの一般的な型で仮に置いたもの
-- （2026-12-17 のオーナー決定「一般論で設計してよい。ただし後で改修の余地があるとメモを残す」）。
-- 値・決まり・重みはコードに書かず、下の表の行と ops_settings の行で持つ。
-- オーナーの業務に合わせるときは、行を変える・足すだけで済む。

-- ============================================================
-- §3.5 CS の案件
-- ============================================================

-- 受注（成約）1 回 ＝ 1 行。取引 1 件につき 1 案件（同じ取引がもう一度成約に入っても最初の受注のまま）。
CREATE TABLE ops_cs_engagements (
  engagement_id INTEGER PRIMARY KEY,
  deal_id INTEGER NOT NULL UNIQUE REFERENCES ops_deals (deal_id),
  received_at TEXT NOT NULL,
  received_date TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('active', 'ended'))
) STRICT;

-- ============================================================
-- §3.5 案件分類
-- ============================================================

-- 軸。軸は表の行で足せる（コードに書かない）。
CREATE TABLE ops_cs_class_axes (
  axis TEXT PRIMARY KEY NOT NULL,
  label TEXT NOT NULL,
  source TEXT NOT NULL CHECK (source IN ('hubspot', 'hrhr'))
) STRICT;

-- 軸ごとの値の候補。
CREATE TABLE ops_cs_class_values (
  axis TEXT NOT NULL REFERENCES ops_cs_class_axes (axis),
  value TEXT NOT NULL,
  label TEXT NOT NULL,
  PRIMARY KEY (axis, value)
) STRICT;

-- 分類の履歴（足すだけ）。今の分類 ＝ その案件・軸の最新の行。
-- 人が決めた（manual）あとは、自動の手順は書かない（コード側で止める）。
CREATE TABLE ops_cs_classifications (
  engagement_id INTEGER NOT NULL REFERENCES ops_cs_engagements (engagement_id),
  axis TEXT NOT NULL,
  value TEXT NOT NULL,
  method TEXT NOT NULL CHECK (method IN ('auto', 'manual')),
  decided_by TEXT NOT NULL,
  decided_at TEXT NOT NULL,
  PRIMARY KEY (engagement_id, axis, decided_at),
  FOREIGN KEY (axis, value) REFERENCES ops_cs_class_values (axis, value)
) STRICT;

-- 進め方の型の決まり（版つき）。priority の小さい順に、最初に当たった行の pattern を使う。
-- pattern は support_pattern の値。既存の行は変えず、変わったときは新しい版の行を足す。
CREATE TABLE ops_cs_pattern_rules (
  rule_version INTEGER NOT NULL,
  priority INTEGER NOT NULL,
  axis1 TEXT NOT NULL,
  value1 TEXT NOT NULL,
  axis2 TEXT,
  value2 TEXT,
  pattern TEXT NOT NULL,
  PRIMARY KEY (rule_version, priority),
  FOREIGN KEY (axis1, value1) REFERENCES ops_cs_class_values (axis, value),
  FOREIGN KEY (axis2, value2) REFERENCES ops_cs_class_values (axis, value),
  CHECK ((axis2 IS NULL) = (value2 IS NULL))
) STRICT;

-- ============================================================
-- §3.5 CS 割り振り
-- ============================================================

-- メンバーの得意（職種・地域など）。
CREATE TABLE ops_cs_member_specialties (
  member_id TEXT NOT NULL REFERENCES ops_members (member_id),
  axis TEXT NOT NULL,
  value TEXT NOT NULL,
  PRIMARY KEY (member_id, axis, value),
  FOREIGN KEY (axis, value) REFERENCES ops_cs_class_values (axis, value)
) STRICT;

-- 割り振りの候補（提案だけ。HubSpot にも ops_deal_roles にも書かない）。
-- 同じ案件に前の候補があっても消さない（generated_at が違う行として足す）。
CREATE TABLE ops_cs_assignment_suggestions (
  engagement_id INTEGER NOT NULL REFERENCES ops_cs_engagements (engagement_id),
  generated_at TEXT NOT NULL,
  rank INTEGER NOT NULL CHECK (rank >= 1),
  member_id TEXT NOT NULL REFERENCES ops_members (member_id),
  score INTEGER NOT NULL,
  open_load INTEGER NOT NULL,
  reason_code TEXT NOT NULL,
  rule TEXT NOT NULL,
  PRIMARY KEY (engagement_id, generated_at, rank)
) STRICT;

-- ============================================================
-- 初期の行（設計 §3.5。job_category 〜 support_pattern は [仮・一般論]）
-- ============================================================

INSERT OR IGNORE INTO ops_cs_class_axes (axis, label, source) VALUES
  ('contract_type', '契約種別', 'hubspot'),
  ('contract_round', '契約の回', 'hubspot'),
  ('job_category', '職種', 'hrhr'),
  ('hiring_difficulty', '採用難易度', 'hrhr'),
  ('headcount_band', '募集人数', 'hrhr'),
  ('primary_media', '主な媒体', 'hrhr'),
  ('region', '地域', 'hrhr'),
  ('support_pattern', '進め方の型', 'hrhr');

-- 契約種別（value と label は同じ文字列。HubSpot の contract_type をそのまま使う）
INSERT OR IGNORE INTO ops_cs_class_values (axis, value, label) VALUES
  ('contract_type', 'FS-新規契約', 'FS-新規契約'),
  ('contract_type', 'FS-再契約', 'FS-再契約'),
  ('contract_type', 'FS-その他', 'FS-その他'),
  ('contract_type', 'CS-継続契約', 'CS-継続契約'),
  ('contract_type', 'CS-新規契約深耕', 'CS-新規契約深耕'),
  ('contract_type', 'CS-新規契約紹介', 'CS-新規契約紹介'),
  ('contract_type', 'CS-再契約', 'CS-再契約'),
  ('contract_type', 'CS-その他', 'CS-その他');

-- 契約の回（取引の number_of_sales が 1 なら first、2 以上なら repeat）
INSERT OR IGNORE INTO ops_cs_class_values (axis, value, label) VALUES
  ('contract_round', 'first', '初回'),
  ('contract_round', 'repeat', '2 回目以降');

-- 職種 [仮・一般論]
INSERT OR IGNORE INTO ops_cs_class_values (axis, value, label) VALUES
  ('job_category', 'driver_logistics', 'ドライバー・物流'),
  ('job_category', 'manufacturing', '製造・軽作業'),
  ('job_category', 'care_medical', '介護・医療・福祉'),
  ('job_category', 'sales_service', '販売・接客・サービス'),
  ('job_category', 'office', '事務・管理'),
  ('job_category', 'engineering', '技術・IT'),
  ('job_category', 'construction', '建設・設備'),
  ('job_category', 'other', 'その他');

-- 採用難易度 [仮・一般論]
INSERT OR IGNORE INTO ops_cs_class_values (axis, value, label) VALUES
  ('hiring_difficulty', 'high', '高い'),
  ('hiring_difficulty', 'medium', '普通'),
  ('hiring_difficulty', 'low', '低い');

-- 募集人数 [仮・一般論]
INSERT OR IGNORE INTO ops_cs_class_values (axis, value, label) VALUES
  ('headcount_band', '1', '1 名'),
  ('headcount_band', '2_4', '2〜4 名'),
  ('headcount_band', '5_9', '5〜9 名'),
  ('headcount_band', '10_plus', '10 名以上');

-- 主な媒体 [仮・一般論]
INSERT OR IGNORE INTO ops_cs_class_values (axis, value, label) VALUES
  ('primary_media', 'indeed', 'Indeed'),
  ('primary_media', 'airwork', 'AirWork'),
  ('primary_media', 'other_board', 'その他の求人媒体'),
  ('primary_media', 'multiple', '複数'),
  ('primary_media', 'undecided', '未定');

-- 地域 [仮・一般論]
INSERT OR IGNORE INTO ops_cs_class_values (axis, value, label) VALUES
  ('region', 'hokkaido_tohoku', '北海道・東北'),
  ('region', 'kanto', '関東'),
  ('region', 'chubu', '中部'),
  ('region', 'kinki', '近畿'),
  ('region', 'chugoku_shikoku', '中国・四国'),
  ('region', 'kyushu_okinawa', '九州・沖縄');

-- 進め方の型 [仮・一般論]
INSERT OR IGNORE INTO ops_cs_class_values (axis, value, label) VALUES
  ('support_pattern', 'light', '軽め'),
  ('support_pattern', 'standard', '標準'),
  ('support_pattern', 'intensive', '重点'),
  ('support_pattern', 'undecided', '未定');

-- 進め方の型の決まり（版 1）[仮・一般論]
--   採用難易度が高い → 重点 / 募集人数が 10 名以上 → 重点 / 採用難易度が低い かつ 募集人数が 1 名 → 軽め
INSERT OR IGNORE INTO ops_cs_pattern_rules
  (rule_version, priority, axis1, value1, axis2, value2, pattern) VALUES
  (1, 10, 'hiring_difficulty', 'high', NULL, NULL, 'intensive'),
  (1, 20, 'headcount_band', '10_plus', NULL, NULL, 'intensive'),
  (1, 30, 'hiring_difficulty', 'low', 'headcount_band', '1', 'light');

-- 設定 [仮・一般論]。得意で見る軸は cs_assign.match_weight. で始まるキーで決まる（軸を足すときはキーを足すだけ）。
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('cs_pattern.rule_version', '1', '使う決まりの版'),
  ('cs_pattern.default', 'standard', '決まりに当たらず、難易度か人数が分かっているときの型'),
  ('cs_assign.max_candidates', '3', '候補の人数'),
  ('cs_assign.load_weight', '1', '担当 1 件あたりの減点'),
  ('cs_assign.match_weight.job_category', '2', '得意な職種が一致したときの加点'),
  ('cs_assign.match_weight.region', '1', '得意な地域が一致したときの加点');

-- ============================================================
-- §4 ビュー: 案件 × 軸の最新の行（設計 §4）
-- ============================================================

-- decided_at が最大の行。同じ時刻の行は主キー (engagement_id, axis, decided_at) で防がれている。
CREATE VIEW ops_v_cs_current_classification AS
SELECT
  c.engagement_id AS engagement_id,
  c.axis AS axis,
  c.value AS value,
  c.method AS method,
  c.decided_by AS decided_by,
  c.decided_at AS decided_at
FROM ops_cs_classifications c
JOIN (
  SELECT engagement_id, axis, MAX(decided_at) AS decided_at
    FROM ops_cs_classifications
   GROUP BY engagement_id, axis
) latest
  ON latest.engagement_id = c.engagement_id
 AND latest.axis = c.axis
 AND latest.decided_at = c.decided_at;
