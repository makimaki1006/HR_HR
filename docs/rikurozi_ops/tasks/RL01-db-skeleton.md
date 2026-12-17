# RL01: DB の骨組み（スキーマ・マイグレーション・CLI・読み取り専用の query・サンプル）

- ブランチ: `task/RL01-db-skeleton`
- 前提: なし（`origin/main`）
- 外部サービス: **触らない**（ネットワークに出るコードを書かない）
- マイグレーション番号: `0001`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md)（以下「設計」）

## 目的

設計 §3.1〜§3.4 のテーブルと §4 の RL01 のビュー 4 本を SQLite に作り、架空のサンプルを入れて、
「メンバー・ユニット・業務日で FS の数字が出る」ことをテストで確かめられる状態にする。以後のタスクはこの上に積む。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/lib.rs` | `pub mod rikurozi_ops;` を 1 行足す（ほかは変えない） |
| `src/rikurozi_ops/mod.rs` | 新規。`pub mod cli; pub mod db; pub mod readonly; pub mod time;` と `#[cfg(test)] mod tests_rl01;` |
| `src/rikurozi_ops/time.rs` | 新規。時刻の検査と業務日 |
| `src/rikurozi_ops/db.rs` | 新規。接続・マイグレーション・サンプルの読み込み |
| `src/rikurozi_ops/readonly.rs` | 新規。読み取り専用の query |
| `src/rikurozi_ops/cli.rs` | 新規。CLI の中身（テストから呼べる形） |
| `src/rikurozi_ops/migrations/0001_init.sql` | 新規 |
| `src/rikurozi_ops/fixtures/sample.sql` | 新規。下の「サンプル」 |
| `src/rikurozi_ops/tests_rl01.rs` | 新規。テスト |
| `src/bin/rikurozi_ops.rs` | 新規。`cli::run` を呼ぶだけ |

これ以外は変えない（`Cargo.toml`・`Dockerfile`・CI・`src/main.rs` を変えない。依存は足さない）。

## やること

### 1. `time.rs`

- `pub fn parse_utc(s: &str) -> anyhow::Result<chrono::DateTime<chrono::Utc>>`: 形は `YYYY-MM-DDTHH:MM:SSZ` だけを受け付ける（`chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%SZ")`）。それ以外はエラー。
- `pub fn jst_date(s: &str) -> anyhow::Result<String>`: 上で読んで 9 時間足した日付を `YYYY-MM-DD` で返す。例 `2027-01-05T15:30:00Z` → `2027-01-06`。

### 2. `migrations/0001_init.sql`

設計 §3.1〜§3.4 の **全テーブル** を、表の列・型・制約どおりに作る。対象:
`ops_units`、`ops_members`、`ops_member_identities`、`ops_unit_memberships`、`ops_calendar_days`、`ops_metrics`、`ops_metric_definitions`、`ops_settings`、`ops_monthly_targets`、`ops_raw_records`、`ops_companies`、`ops_lists`、`ops_list_sources`、`ops_list_batches`、`ops_list_batch_deals`、`ops_deals`、`ops_deal_stage_history`、`ops_deal_roles`、`ops_deal_links`、`ops_funnel_events`、`ops_activities`、`ops_activity_bodies`、`ops_call_matches`。

- すべて `STRICT`。外部キーを張る。
- INDEX: `ops_activities(occurred_date, member_id)`、`ops_activities(deal_id)`、`ops_funnel_events(occurred_date, member_id)`、`ops_funnel_events(deal_id)`、`ops_deal_roles(deal_id, role)`。
- トリガー:
  - `ops_unit_memberships` の期間の重なりを INSERT・UPDATE で拒否（設計 §3.1 の SQL。UPDATE 用は自分の行を除く）。エラーの文言は `ops_unit_membership_overlap`。
  - `ops_metric_definitions`:
    - 同じ `metric` で期間が重なる INSERT を拒否（`ops_metric_definition_overlap`）。期間は `[valid_from_month, valid_to_month)`、`valid_to_month` が NULL なら終わりなし。
    - `metric`・`version`・`source`・`valid_from_month` の UPDATE を拒否（`ops_metric_definition_immutable`）。
    - `valid_to_month` の UPDATE は「元が NULL で、新しい値が `valid_from_month` より後」のときだけ通す。それ以外は拒否（`ops_metric_definition_immutable`）。
- 初期値:
  - `ops_metrics` に設計 §3.1 の 9 指標（`metric`・`label`）。
  - `ops_metric_definitions` に各指標の版 1（`valid_from_month = '2026-01'`、`valid_to_month` NULL、`source` は設計の表どおり。`reference` は空でよい）。
  - `ops_settings` に (`funnel.rule_version`, `1`, `集計に使う出来事の決まりの版`) の 1 行だけ。
- ビュー（設計 §4 の RL01 の 4 本）。**数える元は `ops_metric_definitions` を引いて決める**（SQL に `'zoom_phone'` などを直書きしない）。版は「出来事の業務日の月（`substr(day,1,7)`）が `valid_from_month` 以上かつ（`valid_to_month` が NULL か、それより前）」のものを使う。
  - `ops_v_member_daily_metrics(day, member_id, unit_id, calls, connected_calls, contacts, decision_maker_contacts, appointments, meetings_held, yomi, won, lost)`:
    - `ops_activities`（`member_id` が NULL でないもの）と `ops_funnel_events`（同じ）から、業務日（`occurred_date`）× メンバーで数える。**暦（`ops_calendar_days`）から日を作らない**。
    - 各指標の定義は設計 §3.1 の表のとおり（`appointment_cancelled` はどの指標にも入らない）。
    - 出来事は、`source_event_key` が `derive:v` で始まらないもの（手で入れたもの・サンプル）と、`derive:v{funnel.rule_version}:` で始まるもの（`ops_settings` の値）だけを数える。ほかの版で作った出来事は数えない（版を切り替えても 2 重に数えない。PR #602 レビュー 必-3）。
    - 9 指標のどれかが 1 以上の (day, member_id) だけを行にする。
    - `unit_id` はその日の所属（`ops_unit_memberships` を設計 §3.1 の条件で引く。無ければ NULL）。
  - `ops_v_unit_daily_metrics(day, unit_id, 同じ 9 指標)`: 上を `unit_id` ごとに合計。`unit_id` が NULL の行は除く。
  - `ops_v_unmapped_activities(day, source, activity_type, activity_count)`: `ops_activities.member_id` が NULL のものの件数。
  - `ops_v_calendar_gaps(day)`: `ops_activities` と `ops_funnel_events` の業務日のうち、`ops_calendar_days` に無い日（重複なし）。

### 3. `db.rs`

- `pub const MIGRATIONS: &[(&str, &str)] = &[("0001_init", include_str!("migrations/0001_init.sql"))];`（後のタスクが 1 行ずつ足す）
- `pub fn open(path: &Path) -> anyhow::Result<rusqlite::Connection>`: 親ディレクトリが無ければ作る。開いて `PRAGMA foreign_keys = ON`。
- `pub fn open_in_memory() -> anyhow::Result<rusqlite::Connection>`: 同じくメモリ上で。
- `pub fn migrate(conn: &mut Connection, now: &str) -> anyhow::Result<Vec<String>>`: `migrate_with(conn, MIGRATIONS, now)`。
- `pub fn migrate_with(conn: &mut Connection, migrations: &[(&str, &str)], now: &str) -> anyhow::Result<Vec<String>>`:
  - `now` を `time::parse_utc` で検査する（形が違えばエラーで何もしない）。
  - `ops_schema_migrations(version TEXT PRIMARY KEY, applied_at TEXT NOT NULL) STRICT` が無ければ作る。
  - `migrations` を名前の順に並べ、**未適用のものだけ** を 1 つ 1 トランザクションで当てる（番号の大きいものが先に当たっていても、未適用の小さい番号は当てる）。当てたら `version` と `applied_at = now` を記録。
  - 戻り値は今回当てた `version` の一覧（無ければ空）。
  - 途中で失敗したら、そのファイルの変更は残さずにエラーを返す。
- `pub fn load_sample(conn: &mut Connection) -> anyhow::Result<()>`: `fixtures/sample.sql`（`include_str!`）を 1 トランザクションで当てる。`ops_members` に 1 行でもあれば何もせず、エラー（文言に `既にデータがあります` を含む）。

### 4. `readonly.rs`（読み取り専用の query。レビュー指摘 必-8）

`pub fn query_readonly(path: &Path, sql: &str) -> anyhow::Result<Vec<Vec<String>>>`:

1. `path` が無ければエラー（ファイルを作らない）。`OpenFlags::SQLITE_OPEN_READ_ONLY`（URI フラグは付けない）で開き、`PRAGMA query_only = ON` を実行する。
2. 先頭の空白と SQL のコメント（`--` 行と `/* */`）を飛ばした最初の語（大文字小文字を問わない）で判定する:
   - `SELECT` か `WITH` → 次へ。
   - `PRAGMA` → 名前が `foreign_key_check`・`table_info`・`table_list`・`index_list`・`index_info` のどれかで、文に `=` を含まないときだけ次へ。
   - それ以外 → エラー（`読み取り以外の SQL は受け付けません`）。
3. **1 文だけか** を自前の検査で確かめる（rusqlite 0.32 の `prepare` は後ろの文を黙って捨てるので頼らない。PR #602 レビュー 必-5）。`readonly.rs` に `fn single_statement(sql: &str) -> bool` を書く:
   - 左から 1 文字ずつ読み、`'…'`（中の `''` は 1 文字）・`"…"`（中の `""` も同じ）・`` `…` ``・`[…]` の中と、`--` から行末、`/* … */` の中は読み飛ばす。
   - それ以外で最初に出た `;` の後ろに、空白と注釈以外の文字が 1 つでもあれば偽。`;` が無い、または `;` の後ろが空白と注釈だけなら真。
   - 閉じていない引用・注釈は偽。
   偽ならエラー（`1 つの文だけ受け付けます`）。真なら `prepare` する。
4. `Statement::readonly()` が偽ならエラー。
5. 結果を行ごとに、列の値を文字列にして返す（NULL は空文字、整数・実数はそのまま、文字列はそのまま、BLOB はエラー）。

### 5. `cli.rs` と `src/bin/rikurozi_ops.rs`

- `pub fn run(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32`（戻り値は終了コード）。`args` はサブコマンド以降（プログラム名を含まない）。
- 引数は手で読む（新しい crate を足さない）。共通: `--db PATH`（省略時は環境変数 `RIKUROZI_OPS_DB_PATH`、それも無ければ `data/rikurozi_ops/mock.db`）。
- サブコマンド:
  - `init-db [--db PATH]`: 開いて `migrate`。当てた `version` を 1 行ずつ出す。無ければ `適用するマイグレーションはありません`。終了コード 0。
  - `load-sample [--db PATH]`: `migrate` してから `load_sample`。既にデータがあれば、そのメッセージを `err` に出して終了コード 1。
  - `query [--db PATH] SQL`: `query_readonly`。各行を `|` 区切りで 1 行ずつ出す。拒否・エラーは `err` に出して終了コード 1。
  - 知らないサブコマンド・引数の不足: 使い方を `err` に出して終了コード 2。
- `src/bin/rikurozi_ops.rs`: `--now ISO` があればそれを、無ければ `chrono::Utc::now()` を秒までにして `YYYY-MM-DDTHH:MM:SSZ` で作り、`--now` を除いた引数で `cli::run` を呼び、`std::process::exit` に渡す。**現在時刻を取るのはここだけ。**

### 6. サンプル `fixtures/sample.sql`

すべて架空。下の内容を **過不足なく** 入れる（期待値がこれに依存する）。時刻は UTC、`*_date` は日本時間。
各取引・活動・出来事の時刻は、特に書いていなければ **その業務日の日本時間 11:00（＝ UTC 02:00 の同じ日付）** とする。

**暦**: `ops_calendar_days` に 2027-01-01〜2027-01-31 の 31 日（`month` は `2027-01`）。土日と 2027-01-01（note `元日`）・2027-01-11（note `成人の日`）が `is_business_day=0`、ほかは 1（営業日は 19 日）。2 月は入れない。

**ユニット**（`active_from` はすべて `2026-12-01`）:

| unit_id | name | department |
|---|---|---|
| u-fs-1 | FS 第1ユニット | fs |
| u-fs-2 | FS 第2ユニット | fs |
| u-bpo-1 | コールセンター | bpo |
| u-cs-1 | CS 第1ユニット | cs |

**メンバーと所属**:

| member_id | display_name | role | department | cohort | 所属（valid_from → valid_to） |
|---|---|---|---|---|---|
| m-001 | サンプルA | unit_lead | fs | | u-fs-1（2026-12-01 → NULL） |
| m-002 | サンプルB | player | fs | | u-fs-1（2026-12-01 → NULL） |
| m-003 | サンプルC | player | fs | 2027新卒 | u-fs-1（2027-01-04 → 2027-01-07）、u-fs-2（2027-01-07 → NULL） |
| m-004 | サンプルD | player | bpo | | u-bpo-1（2026-12-01 → NULL） |
| m-005 | サンプルE | unit_lead | fs | | u-fs-2（2026-12-01 → NULL） |
| m-006 | サンプルF | player | cs | | u-cs-1（2026-12-01 → NULL） |
| m-007 | サンプルG | player | cs | | u-cs-1（2026-12-01 → NULL） |

`ops_member_identities`: 全員に `hubspot_owner` の `hs-owner-001`〜`007`（番号はメンバーの番号）。m-001〜m-005 には `zoom_phone_user` の `zp-user-001`〜`005` も。

**会社**（`hubspot_company_id` は `sample-c-1`〜`3`）: 1 `株式会社サンプル物流`、2 `サンプル運輸株式会社`、3 `有限会社サンプル倉庫`。

**取引**（`hubspot_deal_id` は `sample-d-1`〜`6`。`created_at` は 6 だけ `2027-01-20T06:00:00Z`、ほかは `2027-01-04T00:00:00Z`）:

| deal_id | company_id | name | pipeline | stage | owner_member_id |
|---|---|---|---|---|---|
| 1 | 1 | 株式会社サンプル物流_本社 | 21724969 | 52035887 | m-002 |
| 2 | 2 | サンプル運輸株式会社 | 21724969 | 52035890 | m-002 |
| 3 | 3 | 有限会社サンプル倉庫 | 21596025 | 52016153 | m-002 |
| 4 | NULL | サンプル候補4 | default | decisionmakerboughtin | m-003 |
| 5 | NULL | サンプル候補5 | default | appointmentscheduled | m-003 |
| 6 | 3 | サブスク新規_有限会社サンプル倉庫 | 22417753 | sample-stage-acct-1 | m-002 |

**取引のつながりと役割**:
- `ops_deal_links`: (3 → 6, `accounting`, source `hubspot`)。
- `ops_deal_roles`（`external_owner_id` はメンバーの `hs-owner-00N`）:

| deal_id | role | member_id | valid_from_at |
|---|---|---|---|
| 1 | owner | m-002 | 2027-01-04T00:00:00Z |
| 2 | owner | m-002 | 2027-01-04T00:00:00Z |
| 3 | owner | m-004 | 2027-01-04T00:00:00Z |
| 3 | bpo_appointment_setter | m-004 | 2027-01-05T02:00:00Z |
| 3 | owner | m-002 | 2027-01-06T01:00:00Z |
| 3 | consultant | m-006 | 2027-01-20T06:00:00Z |
| 4 | owner | m-003 | 2027-01-04T00:00:00Z |
| 5 | owner | m-003 | 2027-01-04T00:00:00Z |

**リスト・配布**:
- `ops_lists`: 1（list_key `hubspot_import:サンプル取り込み_2027-01`、name `サンプルリスト 物流 50-99名`）、2（list_key `hubspot_pipeline:753186575`、name `サンプルリスト コールセンター`）。
- `ops_list_sources`: (`hubspot_import`, `サンプル取り込み_2027-01`, 1)、(`manual`, `sample-alias-1`, 1)、(`hubspot_pipeline`, `753186575`, 2)。
- `ops_list_batches`: 1（list 1、batch_key `2027-01`、distributed_on `2027-01-04`、closes_on `2027-02-01`）、2（list 2、`2027-01`、`2027-01-04`、`2027-02-01`）。
- `ops_list_batch_deals`: (1, 1, m-002)、(1, 2, m-002)、(1, 4, m-003)、(1, 5, m-003)、(2, 3, m-004)。

**活動**（`activity_type='call'`。`source_activity_id` は重ならない任意の文字列。時刻は各業務日の日本時間 10:00〜17:00 の範囲で任意。`counterpart_tail` は NULL でよい。`deal_via` は `deal_id` があれば `direct`、無ければ NULL）:

| source | member_id | 業務日 | 件数 | direction | call_result の内訳 | deal_id の内訳 |
|---|---|---|---|---|---|---|
| zoom_phone | m-002 | 2027-01-05 | 10 | outbound | connected 3・no_answer 7 | 取引1 に 4・取引2 に 6 |
| hubspot | m-002 | 2027-01-05 | 10 | outbound | connected 3・no_answer 7 | 取引1 に 4・取引2 に 6（上と同じ通話の HubSpot 側の記録） |
| zoom_phone | m-002 | 2027-01-05 | 1 | **inbound** | connected | 取引2 |
| zoom_phone | m-002 | **2027-01-06** | 1 | outbound | no_answer | 取引1。`occurred_at` は **`2027-01-05T15:30:00Z`**（日本時間では 01-06 の 00:30） |
| zoom_phone | m-003 | 2027-01-06 | 5 | outbound | connected 1・no_answer 4 | すべて取引4 |
| zoom_phone | m-003 | 2027-01-07 | 4 | outbound | no_answer 4 | すべて取引4 |
| zoom_phone | m-004 | 2027-01-05 | 8 | outbound | connected 2・no_answer 6 | すべて取引3 |
| zoom_phone | NULL | 2027-01-05 | 1 | outbound | no_answer | NULL（担当者が分からない通話） |
| zoom_phone | m-002 | **2027-02-01** | 1 | outbound | connected | 取引1。`occurred_at` は `2027-02-01T01:00:00Z`（暦に無い日） |

ほかに `note` を 1 件: source `hubspot`、m-002、取引1、2027-01-08、`ops_activity_bodies` に `サンプルの商談メモです。`。

**商流の出来事**（`ops_funnel_events`、source はすべて `hubspot`、`source_event_key` は重ならない任意の文字列）:

| deal_id | member_id | event_type | 業務日 | decision_level | agreed | detail |
|---|---|---|---|---|---|---|
| 3 | m-004 | contact | 2027-01-05 | decider | | |
| 3 | m-004 | appointment | 2027-01-05 | | | |
| 1 | m-002 | contact | 2027-01-05 | person | | |
| 2 | m-002 | contact | 2027-01-05 | approver | | |
| 2 | m-002 | appointment | 2027-01-05 | | | |
| 1 | m-002 | appointment_cancelled | 2027-01-07 | | | |
| 3 | m-002 | meeting_held | 2027-01-08 | approver | | |
| 2 | m-002 | meeting_held | 2027-01-08 | approver | | |
| 2 | m-002 | yomi | 2027-01-08 | approver | 1 | B |
| 3 | m-002 | won | 2027-01-20 | | | |

**月の目標**（`ops_monthly_targets`、month `2027-01`）: (member, m-002, calls, 400)、(member, m-002, appointments, 10)、(unit, u-fs-1, calls, 1200)、(department, fs, appointments, 60)。

`ops_raw_records`・`ops_deal_stage_history`・`ops_call_matches` は入れない（空）。

### 7. テスト（`tests_rl01.rs`。テストごとにメモリ上の DB を作る。`now` は `2027-01-31T00:00:00Z` に固定）

**時刻**
- `parse_utc`: `2027-01-05T01:30:00Z` は通る。`2027-01-05 01:30:00`・`2027-01-05T01:30:00+09:00`・`2027-01-05T01:30Z`・空文字はエラー。
- `jst_date("2027-01-05T15:30:00Z") == "2027-01-06"`、`jst_date("2027-01-05T14:59:59Z") == "2027-01-05"`。

**マイグレーション**
- `migrate` を 2 回呼ぶと、1 回目の戻り値の先頭が `"0001_init"`、2 回目は空（後のタスクで増えても壊れないよう、1 回目を完全一致では比べない）。
- `now` の形が違うとエラーで、`ops_schema_migrations` が作られていない。
- `migrate_with` に `[("0002_b", "CREATE TABLE t_b(x INTEGER) STRICT;")]` を当てたあと、`[("0001_a", "CREATE TABLE t_a(x INTEGER) STRICT;"), ("0002_b", ...同じ...)]` を当てると戻り値が `["0001_a"]`。
- 壊れたマイグレーション: `[("0001_ok", "CREATE TABLE ok_t(x INTEGER) STRICT;"), ("0002_bad", "CREATE TABLE bad_t(x INTEGER) STRICT; SELECT * FROM no_such_table;")]` を当てるとエラー。`ops_schema_migrations` に `0002_bad` が無く、`bad_t` も無い。`0001_ok` は記録されている。

**スキーマと制約**（`migrate` のあと。サンプルは入れない）
- 上の 23 テーブルと 4 ビューが `sqlite_master` にある。`ops_settings` は `funnel.rule_version` の 1 行だけ。
- 次はどれもエラーになる: `ops_units.department` に `'sales'`。存在しない `member_id` の `ops_activities`。同じ `(source, source_activity_id)` の `ops_activities` を 2 回。`ops_funnel_events.decision_level` に `'boss'`。`ops_raw_records.payload_json` に `'{not json'`。`ops_deal_links` で `from_deal_id = to_deal_id`。存在しない `deal_id` の `ops_list_batch_deals`。
- `ops_raw_records` に `source='zoom_phone'`・`status='applied'`・正しい JSON の行は入る（レビュー指摘 必-3）。

**サンプル**（`migrate` → `load_sample` のあと）
- `PRAGMA foreign_key_check` が 0 行。
- `ops_v_member_daily_metrics` がちょうど次の 8 行（列の順は calls, connected_calls, contacts, decision_maker_contacts, appointments, meetings_held, yomi, won, lost）:

  | day | member_id | unit_id | 値 |
  |---|---|---|---|
  | 2027-01-05 | m-002 | u-fs-1 | 10, 3, 2, 1, 1, 0, 0, 0, 0 |
  | 2027-01-06 | m-002 | u-fs-1 | 1, 0, 0, 0, 0, 0, 0, 0, 0 |
  | 2027-01-08 | m-002 | u-fs-1 | 0, 0, 0, 0, 0, 2, 1, 0, 0 |
  | 2027-01-20 | m-002 | u-fs-1 | 0, 0, 0, 0, 0, 0, 0, 1, 0 |
  | 2027-02-01 | m-002 | u-fs-1 | 1, 1, 0, 0, 0, 0, 0, 0, 0 |
  | 2027-01-05 | m-004 | u-bpo-1 | 8, 2, 1, 1, 1, 0, 0, 0, 0 |
  | 2027-01-06 | m-003 | u-fs-1 | 5, 1, 0, 0, 0, 0, 0, 0, 0 |
  | 2027-01-07 | m-003 | u-fs-2 | 4, 0, 0, 0, 0, 0, 0, 0, 0 |

  （2027-01-07 の m-002 の行は無い。キャンセルはどの指標にも入らないため）
- `ops_v_unit_daily_metrics` の calls: (2027-01-06, u-fs-1) = 6、(2027-01-07, u-fs-2) = 4、(2027-02-01, u-fs-1) = 1。(2027-01-07, u-fs-1) の行は無い。
- `ops_v_unmapped_activities` がちょうど (2027-01-05, zoom_phone, call, 1) の 1 行。
- `ops_v_calendar_gaps` がちょうど (`2027-02-01`) の 1 行。
- 所属の重なり（レビュー指摘 必-5）:
  - (m-003, u-fs-1, 2027-01-05, NULL) の INSERT はエラー（文言に `ops_unit_membership_overlap`）。
  - (m-001, u-fs-2, 2026-11-01, 2026-12-01) の INSERT は通る（境目が同じ日は重ならない）。
  - m-003 の 2 本目（valid_from 2027-01-07）の `valid_from` を `2027-01-06` に UPDATE するとエラー。
- 指標の版（レビュー指摘 直-1）:
  - `calls` と `connected_calls` の版 1 の `valid_to_month` を `'2027-02'` に UPDATE し、版 2（source `hubspot`、valid_from_month `'2027-02'`）を INSERT する。そのあと:
    - (2027-01-05, m-002) の calls は 10、connected_calls は 3（1 月は版 1 のまま）。(2027-01-05, m-004) の calls は 8。
    - (2027-02-01, m-002) の行は無い（2 月は HubSpot で数え、HubSpot の 2 月の通話は無い）。
  - 次はどれもエラー（文言に `ops_metric_definition_` を含む）: 版 1 の `source` を `'hubspot'` に UPDATE。閉じた版 1 の `valid_to_month` を `'2027-03'` に UPDATE。`calls` の版 3（valid_from_month `'2027-03'`、valid_to_month NULL）を INSERT（版 2 と重なる）。
- 出来事の版（PR #602 レビュー 必-3）: (2027-01-05, m-002) の appointments は 1。`ops_funnel_events` に取引 1・m-002・`appointment`・2027-01-05・`source_event_key='derive:v2:appointment:sample-d-1:2027-01-05'` を足しても 1 のまま。`ops_settings` の `funnel.rule_version` を `2` にすると 2（手で入れた出来事と v2 の出来事）。`derive:v1:` で始まる出来事を足しても、版が 2 の間は数えない。
- `load_sample` を 2 回目に呼ぶとエラー、`ops_members` は 7 行のまま。

**読み取り専用の query**（一時ディレクトリの DB に `migrate` → `load_sample` してから `query_readonly` を呼ぶ）
- 通る: `SELECT calls FROM ops_v_member_daily_metrics WHERE day='2027-01-05' AND member_id='m-002'` → `[["10"]]`。`-- メモ\n select 1` → `[["1"]]`。`WITH x AS (SELECT 2 AS n) SELECT n FROM x` → `[["2"]]`。`PRAGMA foreign_key_check` → 空。
- 1 文の検査（`single_statement` の単体）: 真 `SELECT 1`、`SELECT 1;`、`SELECT 1; -- メモ`、`SELECT 1;/* x */ `、`SELECT ';' AS x`、`SELECT "a;b" FROM (SELECT 1 AS "a;b")`、`SELECT 1 -- ; SELECT 2`。偽 `SELECT 1; SELECT 2`、`SELECT 1;;`、`SELECT 'abc`、`SELECT 1 /* x`。
- 読み取りだけの 2 文も断る: `query_readonly(P, "SELECT 1; SELECT 2")` はエラー（文言に `1 つの文だけ` を含む）。
- エラー: `DELETE FROM ops_members`、`INSERT INTO ops_metrics VALUES ('x','x')`、`ATTACH DATABASE '<一時ディレクトリ>/other.db' AS o`、`PRAGMA writable_schema = 1`、`PRAGMA journal_mode`、`SELECT 1; DELETE FROM ops_members`、`VACUUM INTO '<一時ディレクトリ>/copy.db'`、`WITH x AS (SELECT 1) DELETE FROM ops_members`。
- 上のエラーのあと、`ops_members` は 7 行のまま。`other.db`・`copy.db` は作られていない。
- 存在しないパスはエラーで、ファイルが作られていない。

**CLI**（`cli::run` を一時ディレクトリの DB に対して呼ぶ。`now` は固定）
- `init-db --db P` が 2 回とも 0。2 回目の出力が `適用するマイグレーションはありません`。
- `load-sample --db P` が 1 回目 0、2 回目 1。
- `query --db P "SELECT calls FROM ops_v_member_daily_metrics WHERE day='2027-01-05' AND member_id='m-002'"` の出力が `10`。
- `query --db P "DELETE FROM ops_members"` が 1。
- `no-such-command` が 2。

## 受け入れ条件

次がすべて成り立つこと。PR に実際の出力を貼る。

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（上のテストが全部入っている。`#[ignore]` なし）。
3. `cargo test --lib` で、落ちるのが既知の日付依存の 2 本だけ（名前を PR に書く）。
4. 次を順に流して、最後の行が `10|3|2|1|1|0|0|0|0` になる。
   ```sh
   rm -f data/rikurozi_ops/rl01.db
   cargo run -q --bin rikurozi_ops -- init-db --db data/rikurozi_ops/rl01.db
   cargo run -q --bin rikurozi_ops -- init-db --db data/rikurozi_ops/rl01.db   # 「適用するマイグレーションはありません」
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl01.db
   cargo run -q --bin rikurozi_ops -- query --db data/rikurozi_ops/rl01.db "SELECT calls, connected_calls, contacts, decision_maker_contacts, appointments, meetings_held, yomi, won, lost FROM ops_v_member_daily_metrics WHERE day='2027-01-05' AND member_id='m-002'"
   ```
5. `cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl01.db; echo $?` が `1`。
6. `cargo run -q --bin rikurozi_ops -- query --db data/rikurozi_ops/rl01.db "DELETE FROM ops_members"; echo $?` が `1`。
7. `git status --porcelain data/` が何も出さない（DB はコミットされない）。
8. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」の表にないファイルが無い。
9. GitHub Actions の `CI` が緑（既知の 2 本を除く）。

## やらないこと

- 外部サービスへの接続。取り込み（RL03）。
- RL02 以降のビュー（予実・消化・照合・CS・結び付け）。録画まわりの表（RL07）と CS の表（RL05・RL06）。
- 画面・API・アプリへの組み込み。依存の追加。

## 分からないとき

- 設計の表と、この仕様書のサンプル・期待値が食い違ったら、**期待値に合わせるためにスキーマを変えない**。PR を下書きにして「質問」に書く。
- ほかは [`README.md`](README.md) の「分からないとき」に従う。
