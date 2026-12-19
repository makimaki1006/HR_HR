# RL22: 管理向けの架電数の照合（Zoom と HubSpot の差）を書き出す

- ブランチ: `task/RL22-export-calls-check`（`origin/main` から）
- 前提: RL20 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0016`
- 決まり: [`README.md`](README.md)
- 決定: 管理に「架電数の照合（Zoom Phone と HubSpot の差）」を見せることは設計 §1.1（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md)）の「事業部の管理」の中身。書き出しの形・印の境目は設計役の案（オーナー未合意）
- 2026-12-19 追記（§5 の項目 26）: この書き出しの 2 ファイルは、まず管理向け（`export-views` の `all/`）だけに出す。ユニット長・メンバーのフォルダには入れない。直しは [RL28](RL28-views-members-with-rows.md)（このタスクの書き出しは変えない）

## 目的

発信数は Zoom Phone から数え、Zoom の無い日・人は HubSpot の通話で補う（RL18）。2 つの数がずれる人・日は、Zoom の対応が抜けている、HubSpot に通話が残っていない、などの運用の漏れの候補になる。点検（RL13 の `ops-check`）は日 × 人の `member_day_calls.csv` を出すが、期間の全員分で、月の予実と同じ単位（人・ユニット・部署の月の合計）では見られない。月の書き出しとして、照合の数を人・ユニット・部署ごとに出し、印の付いた日 × 人の明細を添える。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0016_calls_check_export.sql` | 新規。設定 1 行 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/calls_check_export.rs` | 新規 |
| `src/rikurozi_ops/check.rs` | `flag_of` を `pub(crate)` にするだけ（中身は変えない） |
| `src/rikurozi_ops/mod.rs` | `pub mod calls_check_export;` と `#[cfg(test)] mod tests_rl22;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `export-calls-check`。`USAGE` に 1 行 |
| `src/rikurozi_ops/tests_rl22.rs` | 新規 |

## やること

### 1. 設定（`0016`、`INSERT OR IGNORE`）

| key | value | note |
|---|---|---|
| `calls_check.min_calls` | `20` | [仮] 照合の印を付ける最小の件数（日 × 人の Zoom か HubSpot の件数がこれ以上の日だけ印を付ける）。`ops-check` の `--min-calls` の既定と同じ値（2026-12-19 設計役の案） |

印の決まりは RL13 の `check::flag_of` をそのまま使う（`unmapped`・`hubspot_missing`・`zoom_missing`・`hubspot_low`・`hubspot_high`。割合の境目 0.9・1.1 も RL13 のまま）。

### 2. 関数

`pub fn export_calls_check(conn: &Connection, month: &str, as_of: &str, out_dir: &Path) -> anyhow::Result<CallsCheckExport>`

- 引数の検査・`out_dir` の決まり（無いか空。途中で失敗したら書きかけを消す）・暦（`as_of` が `ops_calendar_days` に無ければエラー）は RL14 の `export_summary` と同じ。DB には書かない。
- 設定 `calls_check.min_calls` が無い・1 以上の整数でなければ（`ops-check` の `--min-calls` と同じく 1 以上）「設定 calls_check.min_calls が無い、または形が違います（1 以上の整数で指定してください）」で止め、何も書かない。この設定は `readonly::check_settings` には足さない（`readonly.rs` は触らない。RL20 の `list_batch.export_from` と同じ扱い）。
- 期間は `month` の 1 日から `as_of` まで（両端を含む）。元は RL04 の `ops_v_call_reconciliation` の、`day` が期間の中の行。
- `CallsCheckExport` は `rows`（`calls_check.csv` の行の数）・`flagged_days`（`calls_check_days.csv` の行の数）。

### 3. `calls_check.csv`（BOM 付き）

見出し `scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged`。

- 行: 期間の `ops_v_call_reconciliation` を合計したもの。`scope_type` は `member`・`unit`・`department`・`unmapped`。
  - `member`: `member_id` ごと。
  - `unit`: その日の所属（`valid_from <= day` かつ `valid_to` が NULL か `day < valid_to`）。RL18 の `calls_source.csv` と同じ決め方。所属の無い人は unit の行に入らない。
  - `department`: RL18 の `calls_source.csv` と同じ決め方（unit の `department`、所属が無ければメンバーの `department`）。
  - `unmapped`: `member_id` が NULL の行の合計を 1 行（`scope_id` は空）。無ければ行を作らない。
- `hubspot_per_zoom_pct`: `hubspot_calls × 100 ÷ zoom_calls` を小数 1 桁に四捨五入（`zoom_calls` が 0 なら空）。
- `member_days`: 合計した日 × 人の行の数。`member_days_flagged`: そのうち `flag_of(member_id, zoom_calls, hubspot_calls, min_calls)` が空でない行の数。
- 並び: `scope_type`（`member`・`unit`・`department`・`unmapped` の順）→ `scope_id`。

### 4. `calls_check_days.csv`（BOM 付き）

見出し `day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag`（RL13 の `member_day_calls.csv` と同じ列）。

- 期間の `ops_v_call_reconciliation` のうち、印が空でない行だけ。並びは `day`、`member_id`（NULL を先に、空で書く）。

### 5. CLI

`export-calls-check [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR`。出力は `rows=N flagged_days=N`。DB は読み取り専用で開く。終了コードは RL18 の決まり（引数を読む段階は 2、値とデータの誤りは 1）。

## テスト（`tests_rl22.rs`）

架空のデータだけで書く。DB は RL13 のテストと同じ並び（`tests_rl13.rs` の組み立ての関数は private なので並びを写す）で作り、`month` = `2027-01`・`as_of` = `2027-01-31`。期待値は RL13 のテストの `member_day_calls.csv` の値から手で足して、**値で** 書く（テストの中の SQL で引き直さない）。

1. `calls_check.csv` の member・unit・department・unmapped の行の値。`m-003` の 2027-01-04〜06 の分は `u-fs-1`、07 日以降は `u-fs-2` に入る。
2. 既定（`20`）: `calls_check_days.csv` は unmapped の 1 行（`2027-01-05`、`member_id` 空）だけ。`member_days_flagged` の合計も 1（RL13 のテスト `min_calls_を変えると印が変わる` と同じ）。
3. 設定を `5` にすると、`calls_check_days.csv` は RL13 のテストの `EXPECTED_MEMBER_DAY_CALLS`（`min_calls` = 5 の値）の印の付いた 3 行と同じ（`2027-01-05` の unmapped、`2027-01-05` の `m-004` の `hubspot_missing`、`2027-01-06` の `m-003` の `hubspot_missing`）。
4. 設定を `1` にすると 6 行: 3 の 3 行に、`2027-01-06` の `m-002`（`hubspot_missing`）、`2027-01-07` の `m-003`（`hubspot_missing`）、`2027-01-13` の `m-003`（Zoom 3・HubSpot 2 で `hubspot_low`）が加わる。どの設定でも `member_days_flagged` の合計と `calls_check_days.csv` の行の数が同じ。
5. 設定の行を消す・`0` にするとエラーで何も書かない。
6. `zoom_calls` が 0 の人の `hubspot_per_zoom_pct` は空。
7. `as_of` が暦に無ければエラー。`out_dir` にファイルがあればエラー。CLI の引数が足りなければ終了コード 2。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で 9〜12 月を書き出し、`calls_check_days.csv` の行が同じ期間の `ops-check` の `member_day_calls.csv` の印の付いた行と同じことを確かめる（結果は報告の中だけに書く）。

## やらないこと

- 印の境目（0.9・1.1）を設定にすること（RL13 の作りのまま。要るなら別のタスク）。
- 照合の決まり（`match-calls`、RL04）を変えること。
- 照合の明細（どの通話が片方にしか無いか）を書き出すこと（通話の 1 件ずつは出さない。日 × 人まで）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
