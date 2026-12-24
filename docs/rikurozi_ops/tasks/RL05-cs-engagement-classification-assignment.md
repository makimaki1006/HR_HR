# RL05: CS の案件・案件分類・割り振り

- ブランチ: `task/RL05-cs-engagement`
- 前提: RL04 がマージ済み（成約の出来事を使う）
- 外部サービス: **触らない**
- マイグレーション番号: `0005`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.5・§6.8

## 目的

CS の流れ「受注 → 案件分類 → CS 割り振り → 案件進行方法出し → MTG 実施」のうち、最初の 3 つを支える。

- 受注（成約）した取引を CS の案件にする。
- 案件を軸ごとに分類する。HubSpot の項目から自動で決まる軸は自動で、人が決める軸は人が選ぶ。**人が決めた分類は自動で上書きしない。**
- 割り振りの事実（コンサル担当）を履歴から出し、まだ割り振っていない案件に担当の候補を出す。候補は提案だけで、HubSpot には書かない。最後は人が選ぶ。

> **[仮・一般論] オーナーの業務に合わせて後で改修する前提。**
> 進め方の型の値と決まり、割り振りの候補の決め方は、2026-12-17 のオーナー決定（「一般論で設計してよい。ただし後で改修の余地があるとメモを残す」）により、採用コンサルの一般的な型で仮に置いたもの。
> **値・決まり・重みは Rust の定数に書かない。** 初期値はマイグレーションの `INSERT OR IGNORE` で表（`ops_cs_class_values`・`ops_cs_pattern_rules`・`ops_settings`）に入れ、コードは表から読むだけにする。改修のときに行を変える・足すだけで済むようにするため。テストでも、表の行を変えると結果が変わることを確かめる。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0005_cs_engagement.sql` | 新規。表 7 つ・初期の行・ビュー 1 本 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/cs.rs` | 新規。案件の作成・自動分類・人の分類・割り振りの状態・候補 |
| `src/rikurozi_ops/fixtures/ingest/rl05.jsonl` | 新規。架空 |
| `src/rikurozi_ops/fixtures/sample_rl05.sql` | 新規。架空の得意（テストだけで使う） |
| `src/rikurozi_ops/mod.rs` | `pub mod cs;` と `#[cfg(test)] mod tests_rl05;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `cs-sync`・`cs-classify`・`cs-status`・`cs-suggest` を足す |
| `src/rikurozi_ops/tests_rl05.rs` | 新規 |

## やること

### 1. 表（`0005_cs_engagement.sql`、すべて `STRICT`）

設計 §3.5 のとおり:
- `ops_cs_engagements`（engagement_id / deal_id UNIQUE / received_at / received_date / status `active`・`ended`）。
- `ops_cs_class_axes`（axis PK / label / source `hubspot`・`hrhr`）。
- `ops_cs_class_values`（axis FK / value / label / PK (axis, value)）。
- `ops_cs_classifications`（engagement_id / axis / value / method `auto`・`manual` / decided_by / decided_at / PK (engagement_id, axis, decided_at) / FK (axis, value)）。
- `ops_cs_pattern_rules`（rule_version INTEGER / priority INTEGER / axis1 TEXT NOT NULL / value1 TEXT NOT NULL / axis2 TEXT NULL / value2 TEXT NULL / pattern TEXT NOT NULL / PK (rule_version, priority) / FK (axis1, value1)・(axis2, value2) → ops_cs_class_values / CHECK ((axis2 IS NULL) = (value2 IS NULL))）。`pattern` は `support_pattern` の値。
- `ops_cs_member_specialties`（member_id FK / axis / value / PK (member_id, axis, value) / FK (axis, value) → ops_cs_class_values）。メンバーの得意（職種・地域など）。
- `ops_cs_assignment_suggestions`（engagement_id FK / generated_at / rank INTEGER CHECK (rank >= 1) / member_id FK / score INTEGER NOT NULL / open_load INTEGER NOT NULL / reason_code TEXT NOT NULL / rule TEXT NOT NULL / PK (engagement_id, generated_at, rank)）。

初期の行（`INSERT OR IGNORE`）:

軸と値（`job_category` 〜 `support_pattern` は [仮・一般論]）:

| axis | label | source | 値（value: label） |
|---|---|---|---|
| `contract_type` | 契約種別 | hubspot | `FS-新規契約`・`FS-再契約`・`FS-その他`・`CS-継続契約`・`CS-新規契約深耕`・`CS-新規契約紹介`・`CS-再契約`・`CS-その他`（value と label は同じ文字列） |
| `contract_round` | 契約の回 | hubspot | `first`: 初回、`repeat`: 2 回目以降 |
| `job_category` | 職種 | hrhr | `driver_logistics`: ドライバー・物流、`manufacturing`: 製造・軽作業、`care_medical`: 介護・医療・福祉、`sales_service`: 販売・接客・サービス、`office`: 事務・管理、`engineering`: 技術・IT、`construction`: 建設・設備、`other`: その他 |
| `hiring_difficulty` | 採用難易度 | hrhr | `high`: 高い、`medium`: 普通、`low`: 低い |
| `headcount_band` | 募集人数 | hrhr | `1`: 1 名、`2_4`: 2〜4 名、`5_9`: 5〜9 名、`10_plus`: 10 名以上 |
| `primary_media` | 主な媒体 | hrhr | `indeed`: Indeed、`airwork`: AirWork、`other_board`: その他の求人媒体、`multiple`: 複数、`undecided`: 未定 |
| `region` | 地域 | hrhr | `hokkaido_tohoku`: 北海道・東北、`kanto`: 関東、`chubu`: 中部、`kinki`: 近畿、`chugoku_shikoku`: 中国・四国、`kyushu_okinawa`: 九州・沖縄 |
| `support_pattern` | 進め方の型 | hrhr | `light`: 軽め、`standard`: 標準、`intensive`: 重点、`undecided`: 未定 |

進め方の型の決まり（`ops_cs_pattern_rules`、rule_version 1、[仮・一般論]）:

| priority | axis1 | value1 | axis2 | value2 | pattern |
|---|---|---|---|---|---|
| 10 | hiring_difficulty | high | | | intensive |
| 20 | headcount_band | 10_plus | | | intensive |
| 30 | hiring_difficulty | low | headcount_band | 1 | light |

設定（`ops_settings`、[仮・一般論]）:

| key | value | note |
|---|---|---|
| `cs_pattern.rule_version` | `1` | 使う決まりの版 |
| `cs_pattern.default` | `standard` | 決まりに当たらず、難易度か人数が分かっているときの型 |
| `cs_assign.max_candidates` | `3` | 候補の人数 |
| `cs_assign.load_weight` | `1` | 担当 1 件あたりの減点 |
| `cs_assign.match_weight.job_category` | `2` | 得意な職種が一致したときの加点 |
| `cs_assign.match_weight.region` | `1` | 得意な地域が一致したときの加点 |

（得意で見る軸は `cs_assign.match_weight.` で始まるキーで決まる。軸を足すときはキーを足すだけ）

ビュー:
- `ops_v_cs_current_classification(engagement_id, axis, value, method, decided_by, decided_at)`: 案件 × 軸の最新の行（`decided_at` が最大。同じ時刻は無い前提。主キーで防がれている）。

割り振りの状態は見る日によって変わるので、ビューにせず関数で出す（下の 5。設計 §3.5・§4、PR #602 レビュー 必-6）。

### 2. 案件の作成（`cs.rs`）

`pub fn sync_engagements(conn: &mut Connection) -> anyhow::Result<usize>`（新しく作った数）
- `ops_funnel_events` の `won` の出来事がある取引ごとに 1 件（同じ取引に `won` が複数あれば、いちばん早いもの）。`received_at`・`received_date` はその出来事から。`status='active'`。
- 取引 1 件につき 1 案件。同じ取引がもう一度成約に入っても最初の受注のまま（設計 §3.5）。
- 既にある案件は変えない（作り直さない）。何度流しても同じ。
- `ended` にする処理は作らない（終わりの決め方は未決）。

### 3. 自動の分類

`pub fn classify_auto(conn: &mut Connection, now: &str) -> anyhow::Result<usize>`（書いた行の数）
- 軸 `contract_type`: 取引の `ops_deal_properties` の `contract_type` の値。値の候補に無い・無いときは書かない。
- 軸 `contract_round`: `number_of_sales` が `1` なら `first`、`2` 以上の整数なら `repeat`。無い・数字でないときは書かない。
- 書く行: method `auto`、decided_by `auto:v1`、decided_at `now`。
- **書かないとき**:
  - その案件・軸の今の分類（最新の行）が `manual`。
  - 今の分類と同じ値（同じ値の行を増やさない）。
- 軸 `support_pattern`（上の 2 軸を書いたあとに決める）:
  - `ops_settings` の `cs_pattern.rule_version` の版の `ops_cs_pattern_rules` を priority の小さい順に見て、案件の今の分類（`ops_v_cs_current_classification`、人が決めたものも使う）が `axis1 = value1`（と、あれば `axis2 = value2`）に当たった最初の行の `pattern`。
  - どれにも当たらず、決まりに出てくる軸（`axis1`・`axis2` に出てくる軸）のどれかに今の分類があれば `cs_pattern.default`。どれにも分類が無ければ書かない。
  - decided_by は `auto:pattern:v{版}`。上の「書かないとき」（今の分類が manual・同じ値）は同じ。
  - 設定のキーが無い・値が候補に無いときはエラー（黙って既定に戻さない）。

### 4. 人の分類

`pub fn classify_manual(conn: &mut Connection, engagement_id: i64, axis: &str, value: &str, member_id: &str, now: &str) -> anyhow::Result<()>`
- 値の候補に無い組み合わせ・知らない案件・知らないメンバーはエラーで何も書かない。
- method `manual`、decided_by `member_id`。今の分類と同じ値でも書く（人が確かめた記録として）。

### 5. 割り振りの状態（見る日の時点）

`pub fn assignment_status(conn: &Connection, as_of: &str) -> anyhow::Result<Vec<AssignmentStatusRow>>`

- 「`as_of` の終わり」＝ 日本時間の `as_of` の翌日 0 時（UTC では `as_of` の 15:00）。これより **前** の記録だけを見る。
- 対象: `status='active'` で `received_date <= as_of` の案件。並びは engagement_id の順。
- 1 行の中身: `engagement_id`・`deal_id`・`received_date`・`state`・`consultant_member_id`・`external_owner_id`・`first_assigned_at`・`first_assigned_date`・`days_to_first_assign`・`current_since_at`。
- 今の担当 ＝ その取引の `ops_deal_roles`（role `consultant`）のうち、`valid_from_at` が「`as_of` の終わり」より前で最新の行。
- `state`: 最新の行の `member_id` があれば `assigned`、`member_id` が NULL で `external_owner_id` があれば `unmapped`（HubSpot に担当はいるが対応表に無い）、行が無い・両方 NULL なら `unassigned`。`consultant_member_id`・`external_owner_id` はその行の値（`unassigned` は両方 NULL）。
- `first_assigned_at`（初めて割り振った時刻）: 受注の時刻（`received_at`）の時点で担当が空でなければ（その時刻以前で最新の行が空でない）`received_at`。空なら、`received_at` より後で「`as_of` の終わり」より前の、最初の空でない行の `valid_from_at`。どちらも無ければ NULL。今は `unassigned` でも、前に割り振ったことがあれば値を持つ。`first_assigned_date` はその業務日、`days_to_first_assign` はそれと `received_date` の暦の日数の差（無ければ NULL）。
- `current_since_at`（今の担当になった時刻）: `unassigned` なら NULL。それ以外は最新の行の `valid_from_at` と `received_at` の遅い方。
- 負荷 `open_load(member, as_of)` ＝ 上の結果で `state='assigned'` かつ `consultant_member_id` がその人の行の数。

### 6. 割り振りの候補（[仮・一般論]）

`pub fn suggest_assignments(conn: &mut Connection, as_of: &str, now: &str) -> anyhow::Result<usize>`（候補を出した案件の数）
- 対象: `assignment_status(as_of)` で `state='unassigned'` の案件（`unmapped` は担当がいるので出さない）。
- 候補になる人: `department='cs'`・`role='player'`・`as_of` に在籍（`joined_on` が NULL か `as_of` 以前、`left_on` が NULL か `as_of` より後）。
- `open_load` ＝ 上の `open_load(member, as_of)`（状態・負荷・候補を同じ時点で決める）。
- 点数 `score` ＝ 一致の加点の合計 − `cs_assign.load_weight` × `open_load`。一致の加点: `ops_settings` の `cs_assign.match_weight.<軸>` の各軸について、案件のその軸の今の分類の値が、その人の `ops_cs_member_specialties` にあれば `<軸>` の値を足す。重みは整数（整数でなければエラー）。
- 並び: `score` の高い順、同じなら `open_load` の少ない順、同じなら member_id の順。上から `cs_assign.max_candidates` 人まで。
- `reason_code`: 一致した軸を名前の順に `,` でつなぎ `match:job_category,region` のように書く。一致が無ければ `match:none`。`rule='score:v1'`、`generated_at=now`。
- 同じ案件に前の候補があっても消さない（`generated_at` が違う行として足す）。同じ `now` で 2 回流したら 2 回目は何もしない（主キーが同じ行は足さない）。
- 候補を HubSpot に書かない・`ops_deal_roles` に書かない。

### 7. CLI

- `cs-sync [--db PATH]`: `created=N`。
- `cs-classify [--db PATH]`: 自動の分類。`written=N`。
- `cs-classify [--db PATH] --engagement N --axis A --value V --member M`: 人の分類。`written=1`。エラーは終了コード 1。
- `cs-status [--db PATH] --as-of D`: `engagement_id|state|consultant_member_id|first_assigned_date|days_to_first_assign` を engagement_id の順に 1 行ずつ（NULL は空）。
- `cs-suggest [--db PATH] --as-of D`: `engagements=N`、続けて `engagement_id|rank|member_id|score|open_load|reason_code` を案件・順位の順に 1 行ずつ（今回の `now` の分だけ）。

## サンプル `fixtures/ingest/rl05.jsonl`（架空。RL03 の形）

RL01 の `load_sample` → RL04 の `rl04.jsonl` の上に流し、`derive_funnel_events(1)` の後で使う前提。

- メンバーは RL01 のサンプル（CS は m-006・m-007）。
- 取引の項目（hubspot deal。既存の取引に `properties` だけ足す更新。updated `2027-01-14T00:00:00Z`）:
  - `r4-d-1`: `contract_type` = `FS-新規契約`、`number_of_sales` = `1`。
- 取引を 4 つ足す（hubspot deal と deal_history。created `2027-01-04T00:00:00Z`、updated `2027-01-14T00:00:00Z`）:
  - `r5-d-1`（架空取引5-1）: 今 21596025 / 52016153、owner hs-owner-002、properties `contract_type` = `CS-継続契約`、`number_of_sales` = `3`。stages: (21724969, 52017683, 2027-01-13T01:00:00Z)。roles: `hubspot_owner_id` [(hs-owner-002, 2027-01-04T00:00:00Z)]、`consultant` [(hs-owner-007, 2027-01-13T02:00:00Z), (hs-owner-006, 2027-01-17T00:00:00Z)]。
  - `r5-d-2`（架空取引5-2）: 今 21596025 / 52016153、owner hs-owner-005、properties `contract_type` = `契約種別にない値`（`number_of_sales` は書かない）。stages: (21724969, 52017683, 2027-01-14T01:00:00Z)。roles: `hubspot_owner_id` [(hs-owner-005, 2027-01-04T00:00:00Z)]、`consultant` [(hs-owner-006, 2027-01-10T00:00:00Z), (null, 2027-01-14T03:00:00Z)]。
  - `r5-d-3`（架空取引5-3）: 今 21596025 / 52016153、owner hs-owner-002、properties なし。stages: (21724969, 52017683, 2027-01-16T01:00:00Z)。roles: `hubspot_owner_id` [(hs-owner-002, 2027-01-04T00:00:00Z)]、`consultant` [(hs-owner-006, 2027-01-16T02:00:00Z)]。
  - `r5-d-4`（架空取引5-4）: 今 21596025 / 52016153、owner hs-owner-002、properties なし。stages: (21724969, 52017683, 2027-01-14T05:00:00Z)。roles: `hubspot_owner_id` [(hs-owner-002, 2027-01-04T00:00:00Z)]、`consultant` [(hs-owner-999, 2027-01-14T06:00:00Z)]（対応表に無い人）。

`fixtures/sample_rl05.sql`（テストだけで使う）: `ops_cs_member_specialties` に (m-007, job_category, driver_logistics)、(m-006, region, kanto)。

## テスト（`tests_rl05.rs`。`migrate` → `load_sample` → `rl04.jsonl` → `rl05.jsonl` を `ingest_file` → `derive_funnel_events(1)` → `sync_engagements`）

**案件**
- `sync_engagements` の戻り値が 6。案件は RL01 のサンプルの取引 3（won 2027-01-20）、`r4-d-1`（2027-01-12）、`r5-d-1`（2027-01-13）、`r5-d-2`（2027-01-14）、`r5-d-4`（2027-01-14）、`r5-d-3`（2027-01-16）。もう一度呼ぶと 0。

**割り振りの状態**（`assignment_status`。PR #602 レビュー 必-6）
- `as_of = 2027-01-15`: 4 行（取引 3 と `r5-d-3` はまだ受注していないので出ない）。
  - `r4-d-1`: `unassigned`、first_assigned NULL。
  - `r5-d-1`: `assigned` m-007、first_assigned_at `2027-01-13T02:00:00Z`、days 0、current_since_at 同じ。
  - `r5-d-2`: `unassigned`（受注前の 01-10 に m-006 が入り、01-14T03:00 に空にした）。first_assigned_at は受注の時刻 `2027-01-14T01:00:00Z`、days 0（受注の時点では担当がいた）。
  - `r5-d-4`: `unmapped`、consultant_member_id NULL、external_owner_id `hs-owner-999`。
  - 負荷: m-006 は 0、m-007 は 1。
- `as_of = 2027-01-17`: `r5-d-3` が `assigned` m-006（first `2027-01-16T02:00:00Z`、days 0）。`r5-d-1` は `assigned` m-006、current_since_at `2027-01-17T00:00:00Z`、first_assigned_at は `2027-01-13T02:00:00Z` のまま。負荷: m-006 は 2、m-007 は 0。
- `as_of = 2027-01-20`: 取引 3 が `assigned` m-006、first_assigned_date `2027-01-20`、days 0（成約の前に入れた担当は受注の時刻に割り振ったとみなす）。
- 同じ DB で `as_of` を 01-15 → 01-17 → 01-15 と変えても、01-15 の結果は最初と同じ（後の日の記録を見ない）。

**自動の分類**（`now = 2027-01-15T00:00:00Z`）
- `classify_auto` の戻り値が 4: `r4-d-1` の (contract_type `FS-新規契約`)・(contract_round `first`)、`r5-d-1` の (`CS-継続契約`)・(`repeat`)。`r5-d-2` は値が候補に無いので書かない。取引 3 は項目が無いので書かない。
- 同じ `now` の 1 秒後にもう一度呼ぶと 0（同じ値は書かない）。
- `r4-d-1` の `contract_round` を人が `repeat` にしたあと（`classify_manual`、m-006、`2027-01-15T01:00:00Z`）、自動を呼んでも `ops_v_cs_current_classification` は `repeat`・`manual` のまま。
- `support_pattern` に候補に無い値（`fast`）を入れようとするとエラーで、行が増えない。知らない案件 `999` もエラー。

**進め方の型**（`r4-d-1` の案件。時刻は順に進める）
- 人が `hiring_difficulty` を `high` にして自動を呼ぶ → `support_pattern` に `intensive`（`auto:pattern:v1`）が書かれる。
- 人が `hiring_difficulty` を `low`、`headcount_band` を `1` にして自動を呼ぶ → `light`。
- 人が `headcount_band` を `5_9` にして自動を呼ぶ → どの行にも当たらないので `standard`（`cs_pattern.default`）。
- 人が `support_pattern` を `intensive` にしたあと、自動を呼んでも `intensive`・`manual` のまま。
- 表の行を変えると結果が変わる（コードに埋め込んでいない確かめ）: 別の案件で `ops_cs_pattern_rules` の priority 10 の pattern を `standard` に UPDATE し、`hiring_difficulty=high` で自動を呼ぶと `standard`。`ops_settings` の `cs_pattern.default` を消して、決まりに当たらない案件で自動を呼ぶとエラー。

**候補**（`as_of = 2027-01-15`、`now = 2027-01-15T02:00:00Z`）
- 得意を入れない状態: 対象は `r4-d-1` と `r5-d-2` の 2 件（戻り値 2。`r5-d-4` は `unmapped` なので出さない）。`open_load` は 01-15 の時点で m-006 が 0、m-007 が 1（`r5-d-1`）。取引 3（01-20 受注）は負荷に入らない。どちらの案件も (1, m-006, score 0, load 0, `match:none`)、(2, m-007, score -1, load 1, `match:none`)。候補は 2 人だけ（CS の player が 2 人）。
- 同じ `now` でもう一度呼ぶと行が増えない。`ops_deal_roles` の行数が変わらない。
- 得意あり: `sample_rl05.sql` を当て、`r4-d-1` に人が `job_category=driver_logistics`・`region=kanto` を入れてから（m-006、`2027-01-15T01:30:00Z`）、`now = 2027-01-15T03:00:00Z` で呼ぶ。`r4-d-1` は (1, m-006, score 1, load 0, `match:region`)、(2, m-007, score 1, load 1, `match:job_category`)（点数が同じなので負荷の少ない方が先）。`r5-d-2` は分類が無いので (1, m-006, 0)、(2, m-007, -1)。
- 重みを変える: `cs_assign.match_weight.job_category` を `4` にして `now = 2027-01-15T04:00:00Z` で呼ぶと、`r4-d-1` の 1 位が m-007（score 3）、2 位が m-006（score 1）。`cs_assign.max_candidates` を `1` にすると各案件 1 人。`cs_assign.load_weight` を `abc` にするとエラーで行が増えない。
- m-007 の `left_on` を `2027-01-15` にすると、候補は m-006 の 1 人だけになる。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. 次を流して、最後の 3 つの出力が下のとおり。
   ```sh
   rm -f data/rikurozi_ops/rl05.db
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl05.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-14T03:00:00Z ingest --db data/rikurozi_ops/rl05.db --file src/rikurozi_ops/fixtures/ingest/rl04.jsonl
   cargo run -q --bin rikurozi_ops -- --now 2027-01-14T03:10:00Z ingest --db data/rikurozi_ops/rl05.db --file src/rikurozi_ops/fixtures/ingest/rl05.jsonl
   cargo run -q --bin rikurozi_ops -- derive-events --db data/rikurozi_ops/rl05.db
   cargo run -q --bin rikurozi_ops -- cs-sync --db data/rikurozi_ops/rl05.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-15T00:00:00Z cs-classify --db data/rikurozi_ops/rl05.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-15T02:00:00Z cs-suggest --db data/rikurozi_ops/rl05.db --as-of 2027-01-15
   ```
   最後の 3 つ:
   ```
   created=6
   written=4
   engagements=2
   ```
   に続けて `cs-suggest` の 4 行（engagement_id は環境で決まるので、2 列目以降だけを比べる: `1|m-006|0|0|match:none`、`2|m-007|-1|1|match:none` が 2 回）。
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- 候補や分類を HubSpot に書くこと。
- 型の値・決まり・重みを業務に合わせて決め直すこと（[仮・一般論]。オーナーと後で改修する）。
- 職種・難易度・人数・媒体・地域を HubSpot や求人票から自動で決めること（元の項目が決まってから）。
- 得意（`ops_cs_member_specialties`）を入れる画面・CLI（今はテストのサンプルだけ）。
- 案件を `ended` にすること（終わりの決め方が未決）。
- 引き継ぎ（FS から CS へ）・契約開始の連絡などの業務の段階と期限（RL09。割り振りの済み・未済は RL09 がこのタスクの `assignment_status` を読んで出す）。
- 画面。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。
