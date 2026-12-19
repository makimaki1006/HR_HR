# RL26: 古いリストの回を消化の主の表から外し、使ったことを内訳として別に書き出す

- ブランチ: `task/RL26-old-batches-breakdown`（`origin/main` から。RL25 のマージのあと）
- 前提: RL25 がマージ済み（`summary_export.rs` の同じ所と `metrics.csv` の行を触るため）
- 外部サービス: **触らない**
- マイグレーション番号: `0020`
- 決まり: [`README.md`](README.md)
- 決定（2026-12-19 オーナー、仮。モック版の振り返りで見直す）: 何年も前に配った締め日の無いリストは、消化の割合（主の数字）からは外す。ただし内訳として残し、使った（架電した）ことが分かるように書き出す（オーナー:「外すけど、内訳としてちゃんと使ったことを書くって感じかな。」。[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 22）
- 設計役の案（オーナー未合意）:
  - **締め日のある古い回も同じく外して内訳に回すこと（オーナー確認中）**。オーナーの答えは「締め日の無い」リストだが、外す日より前に配った回は、締め日の有無によらず、受け渡しの期間より前の架電の記録が無いのは同じなので、主の表からは配った日だけで外す（RL20 の `distributed_on >= 値` のまま）。オーナーが「締め日の無い回だけ」と答えたら、主の表の条件に `closes_on IS NULL` を足す別のタスクにする。
  - 外す日の既定を受け渡しの期間の始まり `2026-09-01`（同 §5 の項目 3）にすること。
  - 内訳のファイルの形と、出す回の決まり（その月に架電した回だけ）。

## 目的

RL20 で、`batches.csv` から配った日の古い回を外す設定 `list_batch.export_from` を足した（既定は空で外さない）。オーナーの答えは「主の表からは外す。ただし使ったことは内訳で残す」。今は、外すと `batches.csv` から消えるだけで、その回のリストを今月も架電して使っていることが、どの書き出しにも出ない。

1. 設定の既定を `2026-09-01` にして、主の表（`batches.csv`）からは外す。
2. 外した回のうち、その月に架電した回を `batches_old.csv` に書き出す（回・配った相手・リスト・配った取引・架電した取引・その月に架電した取引）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0020_old_batches.sql` | 新規。設定の既定と説明を変える（下の 1） |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/consumption.rs` | 数え始めの日を渡せる関数を足す（下の 2）。今の `list_consumption` の結果は変えない |
| `src/rikurozi_ops/summary_export.rs` | `batches_old.csv` を足す（下の 3）。`metrics.csv` に 2 行足す（下の 4）。`FILE_NAMES` に 1 つ足す |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl26;` |
| `src/rikurozi_ops/tests_rl26.rs` | 新規 |
| `src/rikurozi_ops/tests_rl17.rs`・`tests_rl20.rs`・`tests_rl18.rs`・`tests_rl25.rs` | 下の「直してよい既存のテスト」だけ |
| `docs/rikurozi_ops/tasks/RL14-summary-export.md` | §2 の設定の既定、§4 に足した行、§7 として `batches_old.csv` を書き足す（「（2026-12-19 RL26 で追加）」と添える） |

`export_summary` の引数と CLI は変えない。CLI の出力の行も変えない（`batches=N` は主の表の行の数のまま）。

### 直してよい既存のテスト

既定が空でなくなるので、既定の空を前提にしたテストは、**テストの中で設定を空にする行を足す**（期待値は変えない）。

| ファイル（`origin/main` 時点） | テスト | 直す所 |
|---|---|---|
| `tests_rl17.rs` | `batches_csv_の行は数が月の中で変わりうる回だけ` | 書き出しの前に `list_batch.export_from` を `''` にする 1 文を足す（回 3・5 は 2026-06-01 に配った回） |
| `tests_rl17.rs` | `outcome_days_を変えると行の絞り込みが変わり_行が無ければエラー` | 同じ |
| `tests_rl20.rs` | `設定が空なら_行はrl20の前と同じ` | 既定が `''` であることを確かめる `assert_eq!` を、設定を `''` にする 1 文に置き換える（既定の値は `tests_rl26.rs` のテスト 1 で確かめる） |
| `tests_rl18.rs` | `書き出しに数え方と内訳が出る` | `metrics.csv` の行の数を 2 つ増やし、名前の並びの後ろに下の 4 の 2 個 |
| `tests_rl25.rs` | `metrics.csv` の行の数を確かめるテスト | 同じ |

ほかに、配った日が `2026-09-01` より前の回を `export_summary` で書き出し、既定の空を前提にしているテストがあれば同じ扱いにし、PR の説明に名前を書く。

## やること

### 1. 設定の既定（`0020`）

```sql
UPDATE ops_settings SET value = '2026-09-01'
 WHERE key = 'list_batch.export_from' AND value = '';
UPDATE ops_settings
   SET note = '[仮] batches.csv（消化の主の表）に出す回の配った日の下限（YYYY-MM-DD）。空なら外さない。外した回のうち、その月に架電した回は batches_old.csv に出す（2026-12-19 オーナー仮決定。既定の 2026-09-01 は受け渡しの期間の始まりで、設計役の案）'
 WHERE key = 'list_batch.export_from';
```

- 値を入れてある DB（人が `UPDATE` した値）は変えない。説明（`note`）だけ書き換える。
- 読み方・エラー（空か `YYYY-MM-DD`、行が無ければエラー）は RL20 のまま。

### 2. 数え始めの日を渡せる消化（`consumption.rs`）

`pub fn list_consumption_from(conn: &Connection, batch_id: i64, from: &str, as_of: &str) -> Result<Vec<ConsumptionRow>>`

- 数える期間の始まりを「`distributed_on` と `from` の遅い方」にする。終わりは今と同じ（`closes_on` と `as_of` の翌日の早い方）。期間が空なら架電は 0。母数（`deals_total`）は今と同じく配った時点の取引。
- `from` は `YYYY-MM-DD`（形が違えばエラー）。
- 今の `list_consumption(conn, batch_id, as_of)` は、`list_consumption_from(conn, batch_id, <distributed_on>, as_of)` と同じ結果にする（中を共通にしてよい。RL02・RL02a・RL19 のテストの期待値は変えない）。

### 3. `batches_old.csv`（`export-summary`、BOM 付き）

見出し `batch_id,distributed_on,closes_on,deals_total,deals_called,deals_called_in_month,member_id,list_key`。

- 行: 設定 `list_batch.export_from` が空でないとき、`ops_list_batches` のうち次の全部に当たる回（M = `month` の 1 日）。`batch_id` の順。
  - `distributed_on < 設定の値`（主の表から外れた回）
  - `distributed_on <= as_of`
  - `closes_on IS NULL` または `closes_on > M`（月に架電を数える期間がある。先に SQL で絞り、消化を数える回を減らす）
  - `deals_called_in_month >= 1`（その月に架電した回だけ）
- 締め日のある古い回（`closes_on > M`）も入る（上の「設計役の案」。オーナー確認中）。
- 設定が空なら、見出しだけ（外した回が無い）。
- 数える順番（本物のデータでは候補が数年分の付け替えの回になるので、消化を 2 回数えるのは当たった回だけにする）:
  1. SQL で上の最初の 3 つに当たる回を読む。
  2. 各回で `list_consumption_from(conn, batch_id, M, as_of)` だけを数え、`total` の行の `deals_called` を `deals_called_in_month` とする。0 の回はここで捨てる。
  3. 残った回にだけ `list_consumption(conn, batch_id, as_of)` を数え、`total` の行の `deals_total`・`deals_called` を使う（`batches.csv` と同じ数え方。架電はデータのある期間の分だけ）。
- `member_id`・`list_key`: `batches.csv`（RL20）と同じ決め方。`csv_field` を通す。
- 回の結果（アポ・商談・成約）の列は置かない（結果は配った日から `list_batch.outcome_days` 日以内だけを数えるので、古い回ではいつも 0 になる）。
- 途中で失敗したら書きかけを消す（`FILE_NAMES` に足す）。

### 4. `metrics.csv` に足す行

RL25 で足した行のあとに、この順で 2 行。`source` は `calls` の `month` に有効な版の `source`、`fallback_source` は空。

| metric | label | note |
|---|---|---|
| `batches_old.deals_called` | 古い回の架電した取引 | list_batch.export_from より前に配った回（消化の割合からは外す）の、配った取引のうち Zoom Phone の外向きの架電があった取引の数。架電はデータのある期間の分だけ。batches_old.csv |
| `batches_old.deals_called_in_month` | 古い回のその月に架電した取引 | 同じ回の、その月の 1 日から見る日までに架電があった取引の数。その月にこのリストを使ったことを示す。batches_old.csv |

## テスト（`tests_rl26.rs`）

架空のデータだけで書く。DB は RL17 のテストの `filter_db` と同じ並び（private なので写す）に、次を足す。`month` = `2027-02`、`as_of` = `2027-02-28`。期待値は **値で** 書く。

- 回 5（2026-06-01・締め日 2027-02-02）の取引 5 に、2027-02-01 の Zoom の架電を 1 本。
- 回 8（2026-05-01・締め日 NULL、取引 8、リスト 1）を足し、取引 8 に 2027-01-15 の Zoom の架電を 1 本（2 月には架電しない）。
- 回 9（2026-05-01・締め日 NULL、取引 9、リスト 1）を足し、取引 9 に 2027-02-15 の **HubSpot の通話だけ** を 1 本（Zoom の架電は無い。照合も無い）。
- 1 月の暦（2027-01-01〜31）も足す（テスト 4 で `as_of` = `2027-01-31` を使う）。

1. 新しい DB の `list_batch.export_from` が `2026-09-01`。値を `2026-07-01` にした DB に `migrate` を流し直しても `2026-07-01` のまま（説明だけ変わる）。
2. 既定のまま書き出すと、`batches.csv` は回 2・6・7 の 3 行（RL17 のテスト 3 の行のうち、2026-06-01 に配った回 3・5 が外れたもの。値は RL17 のテスト 3 と同じ）。回 8・9 も出ない。
3. `batches_old.csv` は 2 行: `3,2026-06-01,,1,1,1,,rl17-filter` と `5,2026-06-01,2027-02-02,1,1,1,,rl17-filter`（回 5 は締め日のある古い回。上の「設計役の案」で入る）。回 4（締め日が月初と同じ）・回 8（2 月に架電なし）・回 9（HubSpot の通話だけ。補わない）は出ない。
4. 1 月（`month` = `2027-01`、`as_of` = `2027-01-31`）で書き出すと、回 8 が `deals_called_in_month = 1` で出る（回 3・5 は 1 月に架電が無いので出ない）。
5. 設定を `''` にすると `batches_old.csv` は見出しだけ。`batches.csv` は RL17 のテスト 3 の 5 行（回 5 は `deals_called` が 1 に変わる: `5,2026-06-01,2027-02-02,1,1,0,0,0,0,,rl17-filter`）に、`8,2026-05-01,,1,1,0,0,0,0,,rl17-filter` と `9,2026-05-01,,1,0,0,0,0,0,,rl17-filter` を足した 7 行（`batch_id` の順）。
6. `list_consumption_from`: 回 3 で `from` = `2027-02-11` なら `deals_called` は 0、`2027-02-10` なら 1。`from` が `distributed_on` より前なら `list_consumption` と同じ。`from` = `2027/02/01` はエラー。
7. `metrics.csv` の後ろの 2 行が上の表のとおり。`batches_old.csv` の先頭が BOM。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（上の「直してよい既存のテスト」以外の期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で 9〜12 月を書き出し、`batches_old.csv` の行の数・所要時間（古い回の消化を 2 回数えるので延びる）と、`batches.csv` が RL20 で設定を `2026-09-01` にしたときと同じことを確かめる（結果は報告の中だけに書く）。

## やらないこと

- 回の作り方（RL08）・締め日を変えない（古い回に締め日を付けない）。
- 古い回の消化を「期間の始まりから数え直す」ことはしない（RL20 の「やらないこと」のまま）。
- 古い回の消化を HubSpot の通話で補わない（2026-12-19 オーナー仮決定）。
- `progress.csv`・`cs.csv`・`calls_source.csv`・`meetings_level.csv` は変えない。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
