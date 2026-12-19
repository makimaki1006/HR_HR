# RL14: 月の予実・配布の回・CS の割り振りを CSV に書き出す

- ブランチ: `task/RL14-summary-export`（`origin/main` から）
- 前提: RL02（#606）と RL02a、RL16 がマージ済み。RL05 は済み
- 外部サービス: **触らない**（手元の DB を読んで CSV を書くだけ）
- マイグレーション番号: なし（表・ビューを足さない）
- 決まり: [`README.md`](README.md)。決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §2.2・§5（2026-12-18 オーナー: おすすめどおり）

## 目的

1 月のモック版では画面（RL15）はまだ無い（2 月以降）。マネジメントする人が本物のデータの数を見られるように、月の予実（メンバー・ユニット・部門）、配布の回の消化と結果、CS の割り振りの状態を、表計算で開ける CSV にする。数え方は RL02・RL02a・RL05・RL16 のビューと関数をそのまま使い、このタスクで新しい定義を作らない。

- データの欠け（担当の分からない発信など）は RL13 の点検で別に出す。このタスクは数えられた分だけを出す。
- 書き出したファイルは手元にだけ置く（`data/rikurozi_ops/` の下。コミットしない）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/summary_export.rs` | 新規 |
| `src/rikurozi_ops/mod.rs` | `pub mod summary_export;`・`#[cfg(test)] mod tests_rl14;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `export-summary` を足す |
| `src/rikurozi_ops/tests_rl14.rs` | 新規 |

## やること

`pub fn export_summary(conn: &Connection, month: &str, as_of: &str, out_dir: &Path) -> anyhow::Result<SummaryExport>`

- `month` は `YYYY-MM`、`as_of` は `YYYY-MM-DD` で、`as_of` が `month` の中でなければエラー。`as_of` が `ops_calendar_days` に無ければエラー「暦に {as_of} がありません」。`out_dir` は無いか空のディレクトリ（ファイルがあればエラーで、何も書かない）。DB には書かない。
- 5 つのファイルを書く（UTF-8・見出しあり・カンマ区切り。表計算で文字化けしないよう、先頭に BOM を付ける）。途中でエラーになったら、書きかけのファイルを消す。

### 1. `progress.csv`（月の予実）

見出し `scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month`。

- 行: RL02 の `ops_v_member_monthly_progress`（`scope_type` = `member`）・`ops_v_unit_monthly_progress`（`unit`）・`ops_v_department_monthly_progress`（`department`）の、`day = as_of` の行。
- `metric_label`: `ops_metrics.label`（RL16 のあとは `calls` が「発信数」、`connected_calls` が「架電数」）。
- `target`: ビューの値。NULL は空。
- `business_day_seq`・`business_days_in_month`: RL02 の `ops_v_business_day_progress` の `as_of` の行。
- `pace_target`: その日までに届いていたい数 = `target × business_day_seq ÷ business_days_in_month`（整数で割り、端数を切り捨て）。`target` が空・`business_days_in_month` が 0 なら空。
- 並び: `scope_type`（`member`・`unit`・`department` の順）→ `scope_id` → `metric`（RL02 の `report.rs` の `METRICS` の順: `calls`・`connected_calls`・`contacts`・`decision_maker_contacts`・`appointments`・`meetings_held`・`yomi`・`won`・`lost`。`METRICS` を `pub` にして使ってよい）。

### 2. `batches.csv`（配布の回）

見出し `batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key`（後ろの 2 列は 2026-12-19 RL20 で追加）。

- 行: `ops_list_batches` のうち、`distributed_on <= as_of` で、次のどれかに当たる回（M = `month` の 1 日）。`batch_id` の順。（2026-12-19 RL17 で絞った。本物のデータで回が多く書き出しが終わらなかったため。数が月の中で変わりうる回は残す）
  - `distributed_on >= M − list_batch.outcome_days 日`（結果を見る期間が月に重なる。`appointments`・`meetings_held`・`won` が月の中で増えうる）
  - `closes_on IS NULL` または `closes_on > M`（架電を数える期間が月に重なる。`deals_called`・`deals_contact_only` が月の中で増えうる。`consumption::list_consumption` は架電を `distributed_on` から「`closes_on` と `as_of` の翌日の早い方」より前まで数え、`outcome_days` を見ない。RL08 はリスト × 人ごとの最後の回の `closes_on` を NULL にするので、半年前に配った回でも次の回が無ければここに入る）
  - どれにも当たらない回は、その月の書き出しでは 9 列とも数が変わらないので外す。
  - `list_batch.outcome_days` は RL02 の設定（今の値は [仮]）をそのまま読む。行が無い・形が違うときは、RL02 のビューと同じくエラーで何も書かない。新しい設定は足さない。
  - 設定 `list_batch.export_from`（[仮] の値。空なら外さない）は、上の決まりに加えて `distributed_on >= 値` の回だけを書く（2026-12-19 RL20 で追加。架電のデータが無い時期に配った回を外す。値が `as_of` より後でもエラーにしない）。行が無い・値が空でも `YYYY-MM-DD` でもないときはエラーで何も書かない（`list_batch.outcome_days` と同じ扱い。CLI の終了コードは 1）。`progress.csv`・`cs.csv`・`metrics.csv`・`calls_source.csv` には効かない。CLI の出力 `batches=N` は外したあとの行の数。外した回は DB から消さない（点検 RL13 にも足さない）。`readonly::check_settings` には足さない。
  - 既定の値は `2026-09-01`（受け渡しの期間の始まり。2026-12-19 RL26 で追加。`0020_old_batches.sql`）。値が空の DB に `init-db` を流すと `2026-09-01` になり、人が値を入れた DB は変わらない（説明だけ書き換わる）。読み方・エラーは RL20 のまま。外した回のうち、その月に架電した回は `batches_old.csv`（§7）に出す。
- `deals_total`・`deals_called`・`deals_contact_only`: RL02（と RL02a）の `consumption` の、その回・`as_of` の `total` の行。
- `appointments`・`meetings_held`・`won`: RL02 の `ops_v_batch_outcomes` のその回の行のうち、`appointment_date`・`meeting_held_date`・`won_date` がそれぞれ NULL でなく `as_of` 以下の行の数。
- `closes_on` が NULL なら空。
- `member_id`（2026-12-19 RL20 で追加）: その回の `ops_list_batch_deals.member_id` のうち NULL でない値が 1 種類だけならその値（NULL の取引が混ざっていても、NULL でない値が 1 種類ならその値）。NULL でない値が 0 種類・2 種類以上なら空。
- `list_key`（2026-12-19 RL20 で追加）: `ops_list_batches.list_id` → `ops_lists.list_key`。
- `member_id`・`list_key` も、ほかの文字の列と同じく `csv_field` を通す（`,`・`"` を含む値は引用符で囲む）。

### 3. `cs.csv`（CS の割り振り）

見出し `received,assigned,unmapped,unassigned,first_assigned,avg_days_to_first_assign` の 1 行。

- 対象: RL05 の `assignment_status(conn, as_of)` の行のうち、`received_date` が `month` の中のもの。
- `assigned`・`unmapped`・`unassigned`: `state` ごとの数。`first_assigned`: `days_to_first_assign` が NULL でない行の数。`avg_days_to_first_assign`: その平均（小数 1 桁に四捨五入、`first_assigned` が 0 なら空）。

### 4. `metrics.csv`（指標ごとの数え方。2026-12-19 RL18 で追加）

見出し `metric,label,source,fallback_source,note`。9 指標を RL02 の `report.rs` の `METRICS` の順に 1 行ずつ。

- `source` と `note`: `ops_metric_definitions` の `month` に有効な版の値（`note` が NULL なら空）。
- `fallback_source`: `calls` の行だけ設定 `metrics.calls_fallback_source` の値、ほかは空。

9 指標の行のあとに、次の 9 行をこの順で足す（2026-12-19 RL25 で追加。`label`・`note` の文はコードの定数で持つ）。

| metric | label | 元の指標（`source` の出どころ） | note |
|---|---|---|---|
| `meetings_held.decision_maker` | 商談（決裁者） | `meetings_held` | 商談属性が「決定者商談」か「決裁者商談」の商談。接触の「決定者以上」と同じ分け方。meetings_level.csv |
| `meetings_held.non_decision_maker` | 商談（決裁者以外） | `meetings_held` | 商談属性が「担当者商談」の商談。meetings_level.csv |
| `meetings_held.unknown_level` | 商談（役職不明） | `meetings_held` | 商談属性が空か、上の 3 つのどれでもない商談。別に数える（2026-12-19 仮決定）。meetings_level.csv |
| `batches.deals_total` | 配った取引 | なし（`source` は空） | 回で配った時点の取引の数。後から増えた取引は入れない。batches.csv |
| `batches.deals_called` | 架電した取引 | `calls` | 配った取引のうち、配った日から、締め日の前日と見る日の早い方までに Zoom Phone の外向きの架電があった取引の数。HubSpot の通話では補わない。Zoom の通話の記録が無い日・人の架電は入らない（2026-12-19 仮決定）。batches.csv |
| `batches.deals_contact_only` | うちコンタクト経由だけ | `calls` | 架電した取引のうち、コンタクトを通してだけ結び付いた取引の数。batches.csv |
| `batches.appointments` | 回のアポ | `appointments` | 回の取引のうち、配った日から list_batch.outcome_days 日以内にアポのステージに入った取引の数（ステージの記録から数え、架電の記録は使わない）。同じ取引を後の回でも配ったときは、アポの日以前で最も新しい回に付く。そのため progress.csv のアポの数とは合わない。batches.csv |
| `batches.meetings_held` | 回の商談 | `meetings_held` | 同じく商談をした取引の数（付く回の決め方も同じ）。batches.csv |
| `batches.won` | 回の成約 | `won` | 同じく成約した取引の数（付く回の決め方も同じ）。batches.csv |

- `source` は「元の指標」の `ops_metric_definitions` の `month` に有効な版の `source`（元の指標が「なし」の行は空）。`fallback_source` はどの行も空。
- `note` の文に `,` を含めない（今の 9 行と同じく `csv_field` を通す）。

その 9 行のあとに、次の 2 行をこの順で足す（2026-12-19 RL26 で追加。`label`・`note` の文はコードの定数で持つ）。

| metric | label | 元の指標（`source` の出どころ） | note |
|---|---|---|---|
| `batches_old.deals_called` | 古い回の架電した取引 | `calls` | list_batch.export_from より前に配った回（消化の割合からは外す）の、配った取引のうち Zoom Phone の外向きの架電があった取引の数。架電はデータのある期間の分だけ。batches_old.csv |
| `batches_old.deals_called_in_month` | 古い回のその月に架電した取引 | `calls` | 同じ回の、その月の 1 日から見る日までに架電があった取引の数。その月にこのリストを使ったことを示す。batches_old.csv |

- この 2 行も、`source` は `calls` の `month` に有効な版の `source`、`fallback_source` は空（HubSpot の通話では補わない）。

### 5. `calls_source.csv`（発信数の元の内訳。2026-12-19 RL18 で追加）

見出し `scope_type,scope_id,calls,calls_from_zoom,calls_from_fallback`。

- 行: `month` の 1 日から `as_of` までの `ops_v_member_daily_calls_source` を合計したもの。`calls_from_zoom` = `calls_source = 'zoom'` の行の `calls`、`calls_from_fallback` = `'fallback'` の行の `calls`、`calls` = その和。
- `scope_type` は `member`・`unit`・`department`。unit はその日の所属（`ops_v_member_daily_metrics` の `unit_id` と同じ決め方）、department は RL02 の `ops_v_department_monthly_progress` と同じ決め方（unit の `department`、所属が無ければメンバーの `department`）。所属の無い人は member と department の行だけに入る。
- 並びは `progress.csv` と同じ（`scope_type` → `scope_id`）。

### 6. `meetings_level.csv`（商談の役職の内訳。2026-12-19 RL25 で追加）

見出し `scope_type,scope_id,meetings_held,decision_maker,non_decision_maker,unknown_level`。BOM 付き。

- 行: `month` の 1 日から `as_of` までの `ops_v_member_daily_meeting_levels`（RL25 の `0019`）を合計したもの。1 行も無ければ見出しだけ。
- `decision_maker` = 商談の区分（`ops_funnel_events.decision_level`）が `decider` か `approver`、`non_decision_maker` = `person`、`unknown_level` = NULL。どの行も `meetings_held` = 3 つの和。
- `scope_type` の決め方・並び・所属の無い人の扱いは `calls_source.csv` と同じ。
- 途中で失敗したら書きかけを消す（`FILE_NAMES` に足す）。

### 7. `batches_old.csv`（古い回の内訳。2026-12-19 RL26 で追加）

見出し `batch_id,distributed_on,closes_on,deals_total,deals_called,deals_called_in_month,member_id,list_key`。BOM 付き。

- 行: 設定 `list_batch.export_from` が空でないとき、`ops_list_batches` のうち次の全部に当たる回（M = `month` の 1 日）。`batch_id` の順。
  - `distributed_on < 設定の値`（主の表から外れた回）
  - `distributed_on <= as_of`
  - `closes_on IS NULL` または `closes_on > M`（月に架電を数える期間がある。先に SQL で絞り、消化を数える回を減らす）
  - `deals_called_in_month >= 1`（その月に架電した回だけ）
- 締め日のある古い回（`closes_on > M`）も入る（オーナー確認済み、2026-12-19、仮）。
- 設定が空なら、見出しだけ（外した回が無い）。
- `deals_called_in_month`: `consumption::list_consumption_from(conn, batch_id, M, as_of)`（RL26 で足した関数。数える期間の始まりを「`distributed_on` と `from` の遅い方」にする）の `total` の行の `deals_called`。0 の回はここで捨てる（消化を 2 回数えるのは当たった回だけ）。
- `deals_total`・`deals_called`: `consumption::list_consumption(conn, batch_id, as_of)` の `total` の行（`batches.csv` と同じ数え方。架電はデータのある期間の分だけ）。
- `member_id`・`list_key` は `batches.csv`（RL20）と同じ決め方。`csv_field` を通す。
- 回の結果（アポ・商談・成約）の列は置かない（結果は配った日から `list_batch.outcome_days` 日以内だけを数えるので、古い回ではいつも 0 になる）。
- 途中で失敗したら書きかけを消す（`FILE_NAMES` に足す）。
- CLI の出力 `batches=N` は主の表（`batches.csv`）の行の数のまま（`batches_old.csv` の行は数えない）。

### CLI

`export-summary [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR`。出力は `progress_rows=N batches=N cs_received=N`。引数の不足・知らない引数は終了コード 2、日付の形とデータの誤りは終了コード 1（2026-12-19 RL18 で揃えた）。`USAGE` に 1 行足す。

## テスト（`tests_rl14.rs`）

**A. 予実と CS**: 一時ディレクトリの DB に `migrate` → `load_sample`（`now` = `2027-01-14T03:00:00Z`）→ `ingest_file(fixtures/ingest/rl04.jsonl)` → `ingest_file(fixtures/ingest/rl05.jsonl)` → `derive_funnel_events(1)` → `cs::sync_engagements`。`month` = `2027-01`、`as_of` = `2027-01-14`。

1. `progress.csv` に次の行がある（ほかの行もある）。RL16 で契約種別 `CS-` の取引（2027-01-13 の商談・成約）は数えない:
   ```
   member,m-002,calls,発信数,13,400,168,8,19
   member,m-002,appointments,アポ数,1,10,4,8,19
   member,m-002,meetings_held,商談数,5,,,8,19
   member,m-002,won,成約数,1,,,8,19
   unit,u-fs-1,calls,発信数,18,1200,505,8,19
   unit,u-fs-1,meetings_held,商談数,6,,,8,19
   department,fs,appointments,アポ数,4,60,25,8,19
   ```
2. `progress.csv` の行の数が、3 つのビューの `day = '2027-01-14'` の行の数の合計と同じ（テストの中で SQL で数える）。並びが 1 の決まりのとおり（`member` の行がすべて `unit` より前、同じ `scope_id` の中で `calls` が `connected_calls` より前）。
3. `cs.csv` が `received,assigned,unmapped,unassigned,first_assigned,avg_days_to_first_assign` / `4,1,1,2,3,0.0`。`as_of` = `2027-01-31` にすると `6,3,1,2,5,0.0`。
4. 戻り値（CLI の出力）の `cs_received` が 4。
5. エラー: `as_of` = `2027-02-01`（月の外）、`month` = `2027-1`、`as_of` を暦に無い日にする（`ops_calendar_days` から `2027-01-14` を消した写し）、`out_dir` にファイルがある。どれも `out_dir` に何も書かない。
6. ファイルの先頭 3 バイトが BOM（`EF BB BF`）。

**B. 配布の回**: 一時ディレクトリの DB に `migrate` → `load_sample` → RL02 の `cli::load_sample_rl02`。テストの中で 2027-02 の暦（28 日、土日を休み）を `ops_calendar_days` に足す。`month` = `2027-02`、`as_of` = `2027-02-28`。

7. `batches.csv` の `batch_id` = 3 の行の `deals_total,deals_called,deals_contact_only` が `2,2,1`（RL02a の仕様の期待値と同じ）。
8. どの行も、`deals_*` が `consumption` の `total` の行と同じ、`appointments`・`meetings_held`・`won` がテストの中で `ops_v_batch_outcomes` を SQL で数えた値と同じ。
9. `distributed_on` が `as_of` より後の回は行に無い。

**CLI**: A の DB で `export-summary --month 2027-01 --as-of 2027-01-14 --out-dir <一時ディレクトリ>` → 終了コード 0、出力の `cs_received=4`。`--month` が無いと終了コード 2（2026-12-19 RL18 で揃えた）。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る。
3. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が出ない。
4. 本物のデータで書き出したファイル・数を PR に貼らない。

## やらないこと

- 新しい数え方を作ること（ビューと関数をそのまま使う）。
- 欠けの一覧（RL13 の担当）。
- 画面（RL15、2 月以降）。Google スプレッドシートなど外への書き出し。

## 分からないとき

README の「分からないとき」に従う。RL02・RL02a のビューや関数の名前が、マージされたものとこの仕様書で違うときは、マージされたものに合わせ、PR に書く。
