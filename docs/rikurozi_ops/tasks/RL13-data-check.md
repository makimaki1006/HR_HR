# RL13: 取り込んだ本物のデータを点検して、欠けと食い違いを表に出す

- ブランチ: `task/RL13-data-check`（`origin/main` から）
- 前提: RL10 がマージ済み（除外の表 `ops_identity_exclusions` を読む）。RL03・RL04 は済み
- 外部サービス: **触らない**（手元の DB と CSV だけ）
- マイグレーション番号: なし（表・ビューを足さない）
- 決まり: [`README.md`](README.md)。決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §3・§5（2026-12-18 オーナー: おすすめどおり）

## 目的

1 月のモック版で数を見せる前に、本物のデータの欠け（担当の分からない発信・出来事、定義の消えたステージ、HubSpot と Zoom の件数のずれ、取り込めなかった行）を数えて、人が直す所を一覧にする。数を直すのはこのタスクではしない（直すのは RL10 の対応表・RL16 の決まりの表・現場の運用）。

- 現場への運用の直しはまだ頼み方が決まっていない（2026-12-18 時点）。点検は「直る前のデータ」で流すことが前提。欠けがあってもエラーにせず、件数として出す。
- 判断（どの差が問題か）は人がする。このタスクは決まった基準で印を付けるだけ。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/check.rs` | 新規。点検 |
| `src/rikurozi_ops/mod.rs` | `pub mod check;`・`#[cfg(test)] mod tests_rl13;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `ops-check` を足す |
| `src/rikurozi_ops/fixtures/check/hubspot_stages.csv` | 新規（下の「サンプル」） |
| `src/rikurozi_ops/tests_rl13.rs` | 新規 |

## やること

`pub fn run_check(conn: &Connection, opts: &CheckOptions, out_dir: &Path) -> anyhow::Result<CheckSummary>`

`CheckOptions { from: String, to: String, min_calls: i64, stages_file: Option<PathBuf> }`。`from`・`to` は日本時間の業務日 `YYYY-MM-DD`（両端を含む）。`from > to` はエラー。`min_calls` は 1 以上（既定は CLI で 20）。DB には書かない（読むだけ。`Connection` は読み取りで開いてよい）。`out_dir` は無いか空のディレクトリ（ファイルがあればエラーで、何も書かない）。

「期間の中」は、発信・出来事は `occurred_date`、ステージの履歴は `entered_date` が `from` 以上 `to` 以下。

### 出すファイル（どれも UTF-8・見出しあり・カンマ区切り）

1. **`summary.csv`**（見出し `item,value`。行の順はこの表の順。値が無い項目は空）

| item | 値 |
|---|---|
| `from` / `to` | 引数のまま |
| `zoom_calls` | `ops_activities` の `source = 'zoom_phone'`・`activity_type = 'call'`・`direction = 'outbound'` で期間の中の数 |
| `zoom_calls_unmapped` | そのうち `member_id` が NULL の数 |
| `zoom_connected` | そのうち `call_result = 'connected'` の数（営業KPI の架電数と同じ定義） |
| `zoom_connected_unmapped` | `zoom_connected` のうち `member_id` が NULL の数 |
| `hubspot_calls` / `hubspot_calls_unmapped` | 同じく `source = 'hubspot'` |
| `events` | `ops_funnel_events` の期間の中の数（どの版・どのキーも） |
| `events_unmapped` | そのうち `member_id` が NULL の数 |
| `meeting_held` | そのうち `event_type = 'meeting_held'` の数 |
| `meeting_held_unknown_level` | `meeting_held` のうち `decision_level` が NULL の数（商談の区分が分からない） |
| `stage_rows` | `ops_deal_stage_history` の期間の中の行の数 |
| `unknown_stage_rows` | `stages_file` があるとき、そのうち (pipeline, stage) が `stages_file` に無い行の数。無いときは空 |
| `unknown_stages` | 同じく、その (pipeline, stage) の種類の数。`stages_file` が無いときは空 |
| `member_days` | 下の `member_day_calls.csv` の行の数 |
| `member_days_flagged` | そのうち `flag` が空でない行の数 |
| `unmapped_ids` | 下の `unmapped_ids.csv` の行の数 |
| `unmapped_ids_excluded` | そのうち `excluded` が 1 の行の数 |
| `raw_rejected` | `ops_raw_records` の `status = 'rejected'` の数（期間に関係なく全部） |
| `raw_pending` | `ops_raw_pending` の行の数（全部） |
| `calendar_days_missing` | 期間の各日のうち、`ops_calendar_days` に行が無い日の数 |
| `bulk_contact_marks` | 期間の中の業務日（日本時間）に当たる、設定 `funnel.bulk_contact_min_per_minute` で外れる `bpo_51` の記録の数（2026-12-19 RL18 で追加） |
| `list_batch_skips` | `ops_list_batch_skips` の行のうち `day` が期間の中のものの数（2026-12-19 RL18 で追加） |

2. **`member_day_calls.csv`**（見出し `day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag`）: RL04 の `ops_v_call_reconciliation` の期間の中の行。並びは `day`、`member_id`（NULL を先に）。`member_id` が NULL は空。`flag` は次の最初に当たるもの（当たらなければ空）:
   - `unmapped`: `member_id` が NULL
   - `hubspot_missing`: `zoom_calls >= min_calls` かつ `hubspot_calls = 0`
   - `zoom_missing`: `hubspot_calls >= min_calls` かつ `zoom_calls = 0`
   - `hubspot_low`: `zoom_calls >= min_calls` かつ `hubspot_calls * 10 < zoom_calls * 9`（9 割未満）
   - `hubspot_high`: `zoom_calls >= min_calls` かつ `hubspot_calls * 10 > zoom_calls * 11`（1.1 倍より多い）

   （Zoom の発信のうち HubSpot に記録が無い日・記録が抜けている人を見つけるため。境目は人が見て変える前提で、引数の `min_calls` だけを変えられる）

3. **`unmapped_ids.csv`**（見出し `source,external_id,where,rows,excluded`）: 担当の分からない ID。並びは `source`、`external_id`、`where`。
   - `where = 'activity'`: 期間の中の外向きの発信（両方の source）で `member_id` が NULL のもの。`external_id` は取り込み元の行（`raw_id`）の `$.data.user_id`（Zoom）・`$.data.owner_id`（HubSpot）。取り込み元の行が無い・値が無いときは空。`source` は Zoom なら `zoom_phone_user`、HubSpot なら `hubspot_owner`。同じ (source, external_id) を数えて `rows`。
   - `where = 'deal_role'`: `ops_deal_roles` で `member_id` が NULL かつ `external_owner_id` が NULL でないもの（期間に関係なく全部）。`source` は `hubspot_owner`。
   - `excluded`: (source, external_id) が RL10 の `ops_identity_exclusions` にあれば 1、無ければ 0。
4. **`unknown_stages.csv`**（`stages_file` があるときだけ。見出し `pipeline,stage,rows,first_entered_date,last_entered_date`）: 期間の中のステージの履歴のうち、`stages_file` に無い (pipeline, stage) ごと。並びは `pipeline`、`stage`。人が HubSpot の管理者に「何の段階だったか」を聞き、RL16 の `stage-map-version` の CSV にする元にする。
5. **`bulk_contact_minutes.csv`**（見出し `minute_utc,marks`。2026-12-19 RL18 で追加）: 設定 `funnel.bulk_contact_min_per_minute` で外れる 1 分（UTC の `YYYY-MM-DDTHH:MM`）ごとの、期間の中の記録の数。並びは `minute_utc`。外すかどうかの判定は期間に関係なく 1 分の記録の件数で行い、期間の中かどうかで絞るのは数の側。
6. **`skipped_batches.csv`**（見出し `day,member_id,list_key,deals,reason`。2026-12-19 RL18 で追加）: 期間の中の `ops_list_batch_skips` の行。並びは `day`、`member_id`、`list_key`。

`stages_file` は受け渡しの `hubspot/hubspot_stages.csv`（[`data-request.md`](../data-request.md) 3.2。見出し `pipeline,stage,label`。`label` は読まない）。見出しが違えばエラー。

`CheckSummary` は `summary.csv` と同じ項目を持ち、CLI は `summary.csv` の中身（`item=value` を 1 行ずつ）をそのまま出す。

### CLI

`ops-check [--db PATH] --from YYYY-MM-DD --to YYYY-MM-DD --out-dir DIR [--stages FILE] [--min-calls N]`（`--min-calls` の既定は 20）。引数の不足・知らない引数・整数として読めない値は終了コード 2、日付の形・選択肢の誤りとデータの誤りは終了コード 1（2026-12-19 RL18 で揃えた）。`USAGE` に 1 行足す。

## サンプル

`fixtures/check/hubspot_stages.csv`（架空の見出し名。ステージ ID は main のサンプルのもの。`sample-stage-lead-1`・`sample-stage-acct-1` だけ入れない）
```
pipeline,stage,label
21596025,52016153,サンプル1
21724969,1422048803,サンプル2
21724969,52017683,サンプル3
21724969,52035886,サンプル4
21724969,52035887,サンプル5
21724969,52035889,サンプル6
753186575,1095457875,サンプル7
753186575,1325086466,サンプル8
default,1435377571,サンプル9
default,1435377572,サンプル10
default,51997752,サンプル11
default,appointmentscheduled,サンプル12
```

## テスト（`tests_rl13.rs`）

準備: 一時ディレクトリの DB に `migrate` → `load_sample`（`now` = `2027-01-14T03:00:00Z`）→ `ingest_file(fixtures/ingest/rl04.jsonl)` → `ingest_file(fixtures/ingest/rl05.jsonl)` → `derive_funnel_events(1)` → `call_match::match_calls(&mut conn, now)`（matched=1 ambiguous=1）。期間は `2027-01-01`〜`2027-01-31`、`min_calls` = 5、`stages_file` = `fixtures/check/hubspot_stages.csv`。

1. `summary.csv` が次のとおり（この順）:
   ```
   item,value
   from,2027-01-01
   to,2027-01-31
   zoom_calls,34
   zoom_calls_unmapped,1
   zoom_connected,6
   zoom_connected_unmapped,0
   hubspot_calls,14
   hubspot_calls_unmapped,0
   events,31
   events_unmapped,0
   meeting_held,9
   meeting_held_unknown_level,6
   stage_rows,21
   unknown_stage_rows,2
   unknown_stages,2
   member_days,8
   member_days_flagged,3
   unmapped_ids,2
   unmapped_ids_excluded,0
   raw_rejected,0
   raw_pending,0
   calendar_days_missing,0
   ```
2. `member_day_calls.csv` が次のとおり:
   ```
   day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag
   2027-01-05,,1,0,0,1,0,unmapped
   2027-01-05,m-002,10,10,0,10,10,
   2027-01-05,m-004,8,0,0,8,0,hubspot_missing
   2027-01-06,m-002,1,0,0,1,0,
   2027-01-06,m-003,5,0,0,5,0,hubspot_missing
   2027-01-07,m-003,4,0,0,4,0,
   2027-01-13,m-002,2,2,0,2,2,
   2027-01-13,m-003,3,2,1,2,1,
   ```
3. `unmapped_ids.csv` が次のとおり（Zoom の 1 件はサンプルで直接入れた発信なので取り込み元の行が無く、`external_id` は空）:
   ```
   source,external_id,where,rows,excluded
   hubspot_owner,hs-owner-999,deal_role,1,0
   zoom_phone_user,,activity,1,0
   ```
4. `unknown_stages.csv` が次のとおり:
   ```
   pipeline,stage,rows,first_entered_date,last_entered_date
   22417753,sample-stage-acct-1,1,2027-01-12,2027-01-12
   62583420,sample-stage-lead-1,1,2027-01-09,2027-01-09
   ```
5. 除外: 準備のあと `ops_identity_exclusions` に (`hubspot_owner`, `hs-owner-999`, `other`) を入れてから流すと、`unmapped_ids.csv` の 1 行目の `excluded` が 1、`summary.csv` の `unmapped_ids_excluded` が 1。
6. `stages_file` なし: `summary.csv` の `unknown_stage_rows`・`unknown_stages` が空、`unknown_stages.csv` を書かない。
7. `min_calls` = 20: `member_days_flagged` が 1（`unmapped` だけ）。
8. 期間 `2027-02-01`〜`2027-02-28`: `zoom_calls` 1、`member_days` 1、`calendar_days_missing` 28（サンプルの暦は 1 月だけ）。
9. エラー: `from` > `to`、`out_dir` にファイルがある、`stages_file` の見出しが `pipeline,stage` だけ。どれも `out_dir` に何も書かない（すでにあったファイルは変えない）。
10. DB を変えない: 流す前後で `SELECT COUNT(*)` を `ops_funnel_events`・`ops_activities`・`ops_raw_records` で比べて同じ。

**CLI**: 準備の DB で `ops-check --from 2027-01-01 --to 2027-01-31 --out-dir <一時ディレクトリ> --stages src/rikurozi_ops/fixtures/check/hubspot_stages.csv --min-calls 5` → 出力の 4 行目が `zoom_calls=34`・終了コード 0。`--from` が無いと終了コード 2（2026-12-19 RL18 で揃えた）。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る。
3. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が出ない。
4. 本物のデータで流した結果は PR に貼らない（件数も含め）。

## やらないこと

- 数を直すこと（対応表・決まりの表・取り込みを変えること）。
- 営業KPI のシート・トークの振り返りの数と突き合わせること（1 月は人が画面で見比べる。突き合わせのファイルを受け渡しに足すかは、あとで決める）。
- 印の基準を設定の表に持つこと（引数の `min_calls` だけ）。

## 分からないとき

README の「分からないとき」に従う。
