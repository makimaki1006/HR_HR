# RL02: FS の予実・営業日進捗・リストの消化・report

- ブランチ: `task/RL02-fs-progress`
- 前提: RL01 がマージ済み
- 外部サービス: **触らない**
- マイグレーション番号: `0002`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.1・§3.3・§4

## 目的

マネジメントする人が「月の予実（全体 ＞ ユニット ＞ 個人）」「営業日の進み具合」「配ったリストをどれだけ消化したか（配布の回ごと、締め日と見る日で固定）」を、1 つの DB から出せるようにする。
消化は配布の回の対象（配った時点の取引）で数え、後から取引が増えたり、同じリストを翌月に配り直したりしても、過去の回の母数と消化率が変わらないようにする（レビュー指摘 必-1・直-2）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0002_fs_progress.sql` | 新規。ビュー 5 本 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す（ほかは変えない） |
| `src/rikurozi_ops/consumption.rs` | 新規。リストの消化（見る日を引数に取る） |
| `src/rikurozi_ops/report.rs` | 新規。期間の合計 |
| `src/rikurozi_ops/fixtures/sample_rl02.sql` | 新規。RL01 のサンプルに足す分 |
| `src/rikurozi_ops/mod.rs` | `pub mod consumption; pub mod report;` と `#[cfg(test)] mod tests_rl02;` を足す |
| `src/rikurozi_ops/cli.rs` | サブコマンド `report`・`consumption`・`load-sample-rl02` を足す（既存は変えない） |
| `src/rikurozi_ops/tests_rl02.rs` | 新規 |

## やること

### 1. ビュー（`0002_fs_progress.sql`）

- `ops_v_business_day_progress(day, month, is_business_day, business_day_seq, business_days_in_month, calendar_complete)`:
  - `ops_calendar_days` の各日。`business_day_seq` はその月の 1 日からその日までの営業日の数（休日は直前の営業日と同じ数。月初の休日は 0）。`business_days_in_month` はその月の営業日の数。
  - `calendar_complete` は、その月の暦の行数がその月の日数と同じなら 1、足りなければ 0（暦の欠け。レビュー指摘 必-5）。
- `ops_v_member_monthly_progress(day, month, member_id, metric, actual, target)`:
  - 行: 暦の各日 `day` × (member_id, metric)。(member_id, metric) は「その月に `ops_v_member_daily_metrics` で 1 以上の日がある」か「その月の目標がある（scope_type `member`）」組。
  - `actual` は同じ月の 1 日から `day` までの `ops_v_member_daily_metrics` の合計（無ければ 0）。`target` はその月の目標（無ければ NULL）。
  - 指標は RL01 の 9 つ（縦持ち。`metric` は `ops_metrics.metric` の名前）。
- `ops_v_unit_monthly_progress(day, month, unit_id, metric, actual, target)`: 同じ考え方で、`ops_v_unit_daily_metrics`（出来事の日の所属で合計済み）と scope_type `unit` の目標から。
- `ops_v_department_monthly_progress(day, month, department, metric, actual, target)`: `ops_v_member_daily_metrics` をメンバーの `department` で合計したものと、scope_type `department` の目標から。
- `ops_v_batch_outcomes(batch_id, deal_id, member_id, first_call_date, appointment_date, meeting_held_date, won_date)`:
  - `ops_list_batch_deals` の各行。各日付は、その取引の出来事・架電のうち `distributed_on` 以降で最も早い業務日（無ければ NULL）。
  - 架電は外向きの `call` で、`source` はその架電の月に有効な `calls` の版のもの（RL01 のビューと同じ引き方）。取引は架電に付いた `deal_id`、無ければ `ops_call_matches` で対応した HubSpot の通話の `deal_id`。
  - 出来事は `appointment`・`meeting_held`・`won`（`appointment_cancelled` は使わない）。月をまたいでも追う（数か月後の成績とのつながりを見る土台）。

### 2. リストの消化（`consumption.rs`）

```rust
pub struct ConsumptionRow {
    pub scope: String,      // "member" | "unit" | "total"
    pub scope_id: String,   // member_id / unit_id / "total"
    pub deals_total: i64,
    pub deals_called: i64,
}
pub fn list_consumption(conn: &Connection, batch_id: i64, as_of: &str) -> anyhow::Result<Vec<ConsumptionRow>>
```

- `as_of` は業務日 `YYYY-MM-DD`（形が違えばエラー）。存在しない `batch_id` はエラー。
- 数える期間: `distributed_on` 以上、かつ「`closes_on`（NULL なら無し）」と「`as_of` の翌日」の早い方 **より前**。`as_of` が `distributed_on` より前なら期間は空（どの取引も未消化）。
- 「架電があった」: その期間に、外向きの `call`（`source` は架電の月に有効な `calls` の版）で、取引が一致するもの（取引の引き方は `ops_v_batch_outcomes` と同じ）。
- 行（並びは scope の `member` → `unit` → `total`、同じ scope の中は scope_id の昇順）:
  - `member`: 配った相手ごと（`member_id` が NULL の対象は member の行に入れない）。母数はその人に配った取引、消化は **その人の** 架電があった取引。
  - `unit`: 配った相手の `distributed_on` の日の所属ユニットごと。母数はそのユニットの人に配った取引、消化は **誰の架電でも** あった取引（同じ取引に何人かけても 1 件）。
  - `total`: その回の全部の取引。消化は誰の架電でも（担当者が分からない架電も含む）。
- 消化率は出さない（表示側で `deals_called / deals_total`）。

### 3. 期間の合計（`report.rs`）

`pub fn period_totals(conn: &Connection, from: &str, to: &str, scope: ReportScope) -> anyhow::Result<Vec<(String, i64)>>`
- `ReportScope` は `Member(String)` / `Unit(String)` / `All`。`from`・`to` は業務日（両端を含む）。
- `ops_v_member_daily_metrics`（Unit は `ops_v_unit_daily_metrics`、All は member の全員分）の 9 指標の合計を、RL01 のビューの列の順で返す。

### 4. CLI

- `load-sample-rl02 [--db PATH]`: `migrate` してから `fixtures/sample_rl02.sql` を当てる。`ops_members` が空ならエラー（終了コード 1、「先に load-sample を流してください」）。`id='rl02-zp-1'` の活動が既にあればエラー（終了コード 1）。
- `report [--db PATH] --from D --to D [--member ID | --unit ID]`: `metric=値` を 1 行ずつ。
- `consumption [--db PATH] --batch N --as-of D`: `scope|scope_id|deals_total|deals_called` を 1 行ずつ。

### 5. サンプル `fixtures/sample_rl02.sql`（RL01 のサンプルの上に足す。架空）

- 活動（`activity_type='call'`、`direction='outbound'`、時刻は業務日の日本時間 11:00）:

| source_activity_id | source | member_id | 業務日 | call_result | deal_id |
|---|---|---|---|---|---|
| rl02-zp-1 | zoom_phone | m-001 | 2027-01-12 | no_answer | 2 |
| rl02-zp-2 | zoom_phone | m-003 | 2027-01-12 | no_answer | NULL |
| rl02-hs-2 | hubspot | m-003 | 2027-01-12 | no_answer | 5 |

- `ops_call_matches`: (rl02-zp-2 の activity_id, rl02-hs-2 の activity_id, `tail9_3min:v1`, `2027-01-13T00:00:00Z`)。
- 配布の回 3: list 1、batch_key `2027-02`、distributed_on `2027-02-01`、closes_on NULL。対象 (3, 1, m-002)、(3, 4, m-002)。

## テスト（`tests_rl02.rs`。メモリ上の DB に `migrate` → RL01 の `load_sample` → `sample_rl02.sql`）

**営業日**
- `ops_v_business_day_progress`: 2027-01-01 → seq 0、2027-01-04 → 1、2027-01-05 → 2、2027-01-08 → 5、2027-01-11 → 5、2027-01-12 → 6、2027-01-31 → 19。どの日も `business_days_in_month` 19、`calendar_complete` 1。
- 2027-01-15 の行を消すと、1 月のどの行も `calendar_complete` 0。

**予実**
- `ops_v_member_monthly_progress`: (2027-01-08, m-002, calls) → actual 11、target 400。(2027-01-31, m-002, appointments) → 1、10。(2027-01-31, m-002, won) → 1、NULL。(2027-01-04, m-002, calls) → 0、400。
- `ops_v_unit_monthly_progress`: (2027-01-12, u-fs-1, calls) → 17、1200。(2027-01-12, u-fs-2, calls) → 5、NULL。
- `ops_v_department_monthly_progress`: (2027-01-31, fs, appointments) → 1、60。(2027-01-31, bpo, appointments) → 1、NULL。

**リストの消化**（行は `(scope, scope_id, deals_total, deals_called)`）
- 回 1、`2027-01-31`: `[(member,m-002,2,2), (member,m-003,2,2), (unit,u-fs-1,4,4), (total,total,4,4)]`。
  - 取引 2 には同じユニットの m-002 と m-001 がかけているが、ユニット・全体では 1 件（直-2）。
  - 取引 5 は架電そのものに取引が無く、HubSpot の通話との対応で付く（必-2）。
- 回 1、`2027-01-05`: `[(member,m-002,2,2), (member,m-003,2,0), (unit,u-fs-1,4,2), (total,total,4,2)]`（`2027-01-05T15:30:00Z` の架電は業務日 01-06 なので入らない）。
- 回 1、`2027-02-15`: 回 1 は 2027-02-01 に締めているので、2 月の架電（取引 1）を入れず `2027-01-31` と同じ（必-1: 配り直しても過去の回は変わらない）。
- 回 2、`2027-01-31`: `[(member,m-004,1,1), (unit,u-bpo-1,1,1), (total,total,1,1)]`。
- 回 3、`2027-02-01`: `[(member,m-002,2,1), (unit,u-fs-1,2,1), (total,total,2,1)]`。回 3、`2027-01-31`（配る前）: `[(member,m-002,2,0), (unit,u-fs-1,2,0), (total,total,2,0)]`。
- 存在しない回 `99` はエラー。`as_of` が `2027/01/31` はエラー。

**配布の後の結果**
- `ops_v_batch_outcomes` の回 1・取引 2: first_call `2027-01-05`、appointment `2027-01-05`、meeting_held `2027-01-08`、won NULL。回 2・取引 3: `2027-01-05`、`2027-01-05`、`2027-01-08`、`2027-01-20`。回 1・取引 5: first_call `2027-01-12`、ほかは NULL。回 1・取引 1: first_call `2027-01-05`、appointment NULL（キャンセルしか無い）。

**report**
- `period_totals(2027-01-01, 2027-01-31, Member("m-002"))` → calls 11、connected_calls 3、contacts 2、decision_maker_contacts 1、appointments 1、meetings_held 2、yomi 1、won 1、lost 0。
- `Unit("u-fs-2")` の同じ期間 → calls 5、ほか 0。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. 次を流して、出力が下のとおり。
   ```sh
   rm -f data/rikurozi_ops/rl02.db
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl02.db
   cargo run -q --bin rikurozi_ops -- load-sample-rl02 --db data/rikurozi_ops/rl02.db
   cargo run -q --bin rikurozi_ops -- consumption --db data/rikurozi_ops/rl02.db --batch 1 --as-of 2027-01-31
   ```
   ```
   member|m-002|2|2
   member|m-003|2|2
   unit|u-fs-1|4|4
   total|total|4|4
   ```
4. `cargo run -q --bin rikurozi_ops -- report --db data/rikurozi_ops/rl02.db --from 2027-01-01 --to 2027-01-31 --member m-002` の最初の行が `calls=11`。
5. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。`0001_init.sql` に差分が無い。
6. CI が緑（既知の 2 本を除く）。

## やらないこと

- 予測・2 か月後の成績との相関（第 2 段階）。画面。外部サービス。
- 指標の版を切り替えたときの消化の数え直しのテスト（版の引き方は RL01 のビューと同じにするだけ）。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。期待値と定義が食い違うように見えたら、定義を変えずに PR を下書きにして質問する。
