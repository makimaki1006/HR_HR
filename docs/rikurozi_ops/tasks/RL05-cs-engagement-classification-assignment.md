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
- 割り振りの事実（コンサル担当）を履歴から出し、まだ割り振っていない案件に担当の候補を出す。候補は提案だけで、HubSpot には書かない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0005_cs_engagement.sql` | 新規。表 5 つ・初期の行・ビュー 2 本 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/cs.rs` | 新規。案件の作成・自動分類・人の分類・候補 |
| `src/rikurozi_ops/fixtures/ingest/rl05.jsonl` | 新規。架空 |
| `src/rikurozi_ops/mod.rs` | `pub mod cs;` と `#[cfg(test)] mod tests_rl05;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `cs-sync`・`cs-classify`・`cs-suggest` を足す |
| `src/rikurozi_ops/tests_rl05.rs` | 新規 |

## やること

### 1. 表（`0005_cs_engagement.sql`、すべて `STRICT`）

設計 §3.5 のとおり:
- `ops_cs_engagements`（engagement_id / deal_id UNIQUE / received_at / received_date / status `active`・`ended`）。
- `ops_cs_class_axes`（axis PK / label / source `hubspot`・`hrhr`）。
- `ops_cs_class_values`（axis FK / value / label / PK (axis, value)）。
- `ops_cs_classifications`（engagement_id / axis / value / method `auto`・`manual` / decided_by / decided_at / PK (engagement_id, axis, decided_at) / FK (axis, value)）。
- `ops_cs_assignment_suggestions`（engagement_id FK / generated_at / rank CHECK (1〜3) / member_id FK / reason_code / open_load INTEGER / rule TEXT NOT NULL / PK (engagement_id, generated_at, rank)）。

初期の行:
- 軸: (`contract_type`, `契約種別`, hubspot)、(`contract_round`, `契約の回`, hubspot)、(`support_pattern`, `進め方の型`, hrhr)。
- 値:
  - `contract_type`: `FS-新規契約`・`FS-再契約`・`FS-その他`・`CS-継続契約`・`CS-新規契約深耕`・`CS-新規契約紹介`・`CS-再契約`・`CS-その他`（value と label は同じ文字列）。
  - `contract_round`: (`first`, `初回`)、(`repeat`, `2 回目以降`)。
  - `support_pattern`: (`undecided`, `未定`) の 1 つだけ。**ほかの値はオーナーと決めてから足す**（この仕様では足さない）。

ビュー:
- `ops_v_cs_current_classification(engagement_id, axis, value, method, decided_by, decided_at)`: 案件 × 軸の最新の行（`decided_at` が最大。同じ時刻は無い前提。主キーで防がれている）。
- `ops_v_cs_assignment_status(engagement_id, deal_id, received_date, consultant_member_id, assigned_at, assigned_date, days_to_assign, unassigned)`:
  - 今のコンサル担当 ＝ その取引の `ops_deal_roles`（role `consultant`）の最新の行の `member_id`（最新が空なら NULL）。
  - `assigned_at` ＝ 今の担当が NULL なら NULL。今の担当があるときは、最新の consultant の行の `valid_from_at` と受注の時刻（`received_at`）の **遅い方**（成約の前に入れた担当は、受注の時刻に割り振ったとみなす。設計 §6.8。担当を替えたら、替えた時刻になる）。`assigned_date` はその業務日。
  - `days_to_assign` ＝ `assigned_date` と `received_date` の暦の日数の差。担当が無ければ NULL。
  - `unassigned` ＝ 今の担当が NULL なら 1。

### 2. 案件の作成（`cs.rs`）

`pub fn sync_engagements(conn: &mut Connection) -> anyhow::Result<usize>`（新しく作った数）
- `ops_funnel_events` の `won` の出来事がある取引ごとに 1 件（同じ取引に `won` が複数あれば、いちばん早いもの）。`received_at`・`received_date` はその出来事から。`status='active'`。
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
- 軸 `support_pattern` は自動で書かない。

### 4. 人の分類

`pub fn classify_manual(conn: &mut Connection, engagement_id: i64, axis: &str, value: &str, member_id: &str, now: &str) -> anyhow::Result<()>`
- 値の候補に無い組み合わせ・知らない案件・知らないメンバーはエラーで何も書かない。
- method `manual`、decided_by `member_id`。今の分類と同じ値でも書く（人が確かめた記録として）。

### 5. 割り振りの候補

`pub fn suggest_assignments(conn: &mut Connection, as_of: &str, now: &str) -> anyhow::Result<usize>`（候補を出した案件の数）
- 対象: `ops_v_cs_assignment_status` で `unassigned = 1` の案件のうち、`received_date <= as_of` のもの。
- 候補になる人: `department='cs'`・`role='player'`・`as_of` に在籍（`joined_on` が NULL か `as_of` 以前、`left_on` が NULL か `as_of` より後）。
- `open_load` ＝ その人が今の担当になっている `active` の案件の数（`ops_v_cs_assignment_status` の `consultant_member_id`）。
- 並び: `open_load` の少ない順、同じなら member_id の順。上から 3 人まで。`reason_code='least_open_load'`、`rule='least_open_load:v1'`、`generated_at=now`。
- 同じ案件に前の候補があっても消さない（`generated_at` が違う行として足す）。同じ `now` で 2 回流したら 2 回目は何もしない（主キーが同じ行は足さない）。
- 候補を HubSpot に書かない・`ops_deal_roles` に書かない。

### 6. CLI

- `cs-sync [--db PATH]`: `created=N`。
- `cs-classify [--db PATH]`: 自動の分類。`written=N`。
- `cs-classify [--db PATH] --engagement N --axis A --value V --member M`: 人の分類。`written=1`。エラーは終了コード 1。
- `cs-suggest [--db PATH] --as-of D`: `engagements=N`、続けて `engagement_id|rank|member_id|open_load` を案件・順位の順に 1 行ずつ（今回の `now` の分だけ）。

## サンプル `fixtures/ingest/rl05.jsonl`（架空。RL03 の形）

RL01 の `load_sample` → RL04 の `rl04.jsonl` の上に流し、`derive_funnel_events(1)` の後で使う前提。

- メンバーは RL01 のサンプル（CS は m-006・m-007）。
- 取引の項目（hubspot deal。既存の取引に `properties` だけ足す更新。updated `2027-01-14T00:00:00Z`）:
  - `r4-d-1`: `contract_type` = `FS-新規契約`、`number_of_sales` = `1`。
- 取引を 2 つ足す（hubspot deal と deal_history。created `2027-01-04T00:00:00Z`、updated `2027-01-14T00:00:00Z`）:
  - `r5-d-1`（架空取引5-1）: 今 21596025 / 52016153、owner hs-owner-002、properties `contract_type` = `CS-継続契約`、`number_of_sales` = `3`。stages: (21724969, 52017683, 2027-01-13T01:00:00Z)。roles: `hubspot_owner_id` [(hs-owner-002, 2027-01-04T00:00:00Z)]、`consultant` [(hs-owner-007, 2027-01-13T02:00:00Z)]。
  - `r5-d-2`（架空取引5-2）: 今 21596025 / 52016153、owner hs-owner-005、properties `contract_type` = `契約種別にない値`（`number_of_sales` は書かない）。stages: (21724969, 52017683, 2027-01-14T01:00:00Z)。roles: `hubspot_owner_id` [(hs-owner-005, 2027-01-04T00:00:00Z)]、`consultant` [(hs-owner-006, 2027-01-10T00:00:00Z), (null, 2027-01-14T03:00:00Z)]。

## テスト（`tests_rl05.rs`。`migrate` → `load_sample` → `rl04.jsonl` → `rl05.jsonl` を `ingest_file` → `derive_funnel_events(1)` → `sync_engagements`）

**案件**
- `sync_engagements` の戻り値が 4。案件は RL01 のサンプルの取引 3（won 2027-01-20）、`r4-d-1`（2027-01-12）、`r5-d-1`（2027-01-13）、`r5-d-2`（2027-01-14）。もう一度呼ぶと 0。

**割り振りの状態**（`ops_v_cs_assignment_status`）
- 取引 3: consultant m-006、assigned_date `2027-01-20`、days 0、unassigned 0。
- `r4-d-1`: consultant NULL、unassigned 1。
- `r5-d-1`: consultant m-007、assigned_at `2027-01-13T02:00:00Z`、days 0、unassigned 0。
- `r5-d-2`: 受注前（01-10）に m-006 が入ったが、01-14T03:00 に空にしたので、consultant NULL、unassigned 1、assigned_at NULL、days NULL。

**自動の分類**（`now = 2027-01-15T00:00:00Z`）
- `classify_auto` の戻り値が 4: `r4-d-1` の (contract_type `FS-新規契約`)・(contract_round `first`)、`r5-d-1` の (`CS-継続契約`)・(`repeat`)。`r5-d-2` は値が候補に無いので書かない。取引 3 は項目が無いので書かない。
- 同じ `now` の 1 秒後にもう一度呼ぶと 0（同じ値は書かない）。
- `r4-d-1` の `contract_round` を人が `repeat` にしたあと（`classify_manual`、m-006、`2027-01-15T01:00:00Z`）、自動を呼んでも `ops_v_cs_current_classification` は `repeat`・`manual` のまま。
- `support_pattern` に `undecided` 以外を入れようとするとエラーで、行が増えない。知らない案件 `999` もエラー。

**候補**（`as_of = 2027-01-15`、`now = 2027-01-15T02:00:00Z`）
- 対象は `r4-d-1` と `r5-d-2` の 2 件（戻り値 2）。
- `open_load`: m-006 は取引 3 の 1 件、m-007 は `r5-d-1` の 1 件 → 同じなので member_id の順。どちらの案件も (1, m-006, 1)、(2, m-007, 1)。候補は 2 人だけ（CS の player が 2 人）。
- 同じ `now` でもう一度呼ぶと行が増えない。`ops_deal_roles` の行数が変わらない。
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
   created=4
   written=4
   engagements=2
   ```
   に続けて `cs-suggest` の 4 行（`r4-d-1` と `r5-d-2` の engagement_id は環境で決まるので、順位・member_id・open_load だけを比べる: `1|m-006|1`、`2|m-007|1` が 2 回）。
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- 候補や分類を HubSpot に書くこと。
- `support_pattern` の値を決めること（オーナーと決める。設計 §9-7）。
- 分類ごとの得意・地域などの重みづけ（第 2 段階）。
- 案件を `ended` にすること（終わりの決め方が未決）。
- 画面。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。
