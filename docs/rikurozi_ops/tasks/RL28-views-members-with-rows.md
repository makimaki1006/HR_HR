# RL28: 見せ分けを行のある人だけにし、架電数の照合を管理向けだけにする

- ブランチ: `task/RL28-views-members-with-rows`（`origin/main` から）
- 前提: RL21・RL22 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0022`
- 決まり: [`README.md`](README.md)
- 決定（2026-12-19 オーナー、仮。[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 25・26）:
  - 見せ分け（`export-views`）で、その月に行の無いメンバーのフォルダは作らない（行のある人だけ）。
  - HubSpot に記録が無い日が多い人の一覧（架電数の照合の `hubspot_missing`）は、まず管理向けだけに出す。ユニット長のフォルダには入れない。
- 設計役の案（オーナー未合意）: 「行のある」の数え方（下の 2）、管理向けだけにするファイルを設定で持つこと、`calls_check.csv`（人ごとの照合の合計）も `calls_check_days.csv` と同じく管理向けだけにすること、メンバー本人のフォルダにも入れないこと（「まず管理向けだけ」と読んだ）。`calls_check.csv` も入れる理由: そのメンバーの行に人ごとの `zoom_calls`・`hubspot_calls`・`member_days_flagged` があり、ユニット長のフォルダに入れると、誰の HubSpot の記録が欠けているかが `calls_check_days.csv` と同じように読めるため

## 目的

1. RL21 は、`as_of` に所属のある全員のフォルダを作る。仮のチーム（RL18）では担当者の全員が所属に入るので、本物のデータでは多くのフォルダが見出しだけのファイルになった。行のある人だけにする。
2. RL21 の決まりでは、`calls_check.csv`・`calls_check_days.csv`（RL22）は `member_id`・`scope_type` の列で人・ユニットのフォルダにも入る。オーナーの決定で、まず管理向け（`all/`）だけにする。あとで見せる範囲を広げられるよう、ファイル名を設定で持つ。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0022_views_manage_only.sql` | 新規。設定の行 1 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/views_export.rs` | 分け方の決まりを 2 つ直す |
| `src/rikurozi_ops/tests_rl21.rs` | 下の「既存のテストの直し」だけ |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl28;` |
| `src/rikurozi_ops/tests_rl28.rs` | 新規 |

`cli.rs` は触らない（引数も出力の形 `files=N members=N units=N` も変えない。`members` の数の意味が「作ったメンバーのフォルダの数」になるだけ）。

## やること

### 1. 設定（`0022`）

```sql
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('views.manage_only_files', 'calls_check.csv,calls_check_days.csv',
   '[仮] export-views で all/（管理向け）にだけ置くファイルの名前（カンマ区切り）。HubSpot に記録が無い日が多い人の一覧は、まず管理向けだけに出す（2026-12-19 オーナー、仮）');
```

先頭のコメントは `0017` と同じ書き方（仕様書・決定の場所・`INSERT OR IGNORE`・行が無ければ書き出しでエラー）。

### 2. 分け方の直し（`views_export.rs`）

RL21 の §3 の表の前に、1 つ決まりを足す（上から順に最初に当たるもの）:

| 当たるもの | `members/<member_id>/` | `units/<unit_id>/` | `all/` |
|---|---|---|---|
| ファイル名が設定 `views.manage_only_files` にある | 置かない | 置かない | 全部の行 |
| （ここから RL21 の表のまま: `scope_type`/`scope_id` → `member_id` → `metrics.csv` → どれでもない） | | | |

- 設定の値はカンマで分け、前後の空白を除く。空の要素は無視する。空の値（`''`）は「管理向けだけのファイルは無い」（RL21 のまま）。
- 要素に `/`・`\` が入っているか、`.csv` で終わらなければエラー（「設定 views.manage_only_files にファイル名でない値があります」）。設定に書いたファイルが入力に無くてもエラーにしない。
- 設定の行が無ければエラー（「設定 views.manage_only_files がありません。init-db を流してください」）。DB は読み取り専用のまま（設定を読むだけ）。

メンバーの集まりを変える（RL21 §3 の「メンバー」の段落を置き換える）:

- **メンバー**: 読んだ CSV の、メンバーのフォルダに置く決まりのファイル（`scope_type`/`scope_id` か `member_id` で分けるファイル。管理向けだけのファイルと `metrics.csv` は除く）に、そのメンバーの行（`scope_type = 'member'` の `scope_id`、または `member_id` の値）が 1 行以上ある人だけ。`member_id` の順。
- `as_of` の所属があっても行の無い人はフォルダを作らず、`index.csv` にも行を出さない。
- ユニットのフォルダは今のまま（`as_of` に有効な全部のユニット。行が無くても見出しだけで作る）。ユニットに入れる行は今のまま（`as_of` の所属で決める。フォルダの無いメンバーでも、行があればそのメンバーのフォルダはあるので、この場合は起きない）。
- ID の検査（ディレクトリ名にできない ID・大文字と小文字だけ違う ID）は、フォルダを作るメンバーの集まりだけに対して行う。`as_of` の所属だけの人（フォルダを作らない人）の ID は検査に **入れない**（その ID でディレクトリを作らないので、外に書くことは起きない。DB にだけある ID でエラーにしない）。ユニットの ID の検査は RL21 のまま。

`ViewsExport.members` は作ったメンバーのフォルダの数。

### 3. 既存のテストの直し（`tests_rl21.rs`）

RL21 のテストの入力（`write_inputs`）で行があるのは `m-001`〜`m-004` だけなので、次の期待値をこの仕様のとおりに直す（ほかのテストの期待値は変えない）:

- `progress_csv_がメンバーとユニットと全体に分かれる`: `members: 7` → `4`。`members/m-006/progress.csv` は「見出しだけ」ではなく **ファイルもフォルダも無い** ことを確かめる形にする。
- `index_csv_が_all_ユニット_メンバーの順`: メンバーの行を `m-001`〜`m-004` の 4 行にする（`m-005`〜`m-007` の行を消す）。
- `index_csv_に_csv_だけのメンバーが足される`: `members` を `8` → `5`、`index.len()` を `1 + 1 + 4 + 5` にする。
- `cli_の終了コード`: 出力を `files=4 members=4 units=4` にする。
- `metrics_csv_はどこでも同じで_cs_csv_は_all_だけ`: `metrics.csv` の置かれる数 `placed.len()` を `12` → `9` にし、コメントを「all/ 1 つ + ユニット 4 つ + メンバー 4 つ」にする。

直したテストの名前と、直した前後の値を PR に書く。上の 5 本のほかに期待値を変えたくなったら、変えずに設計役に聞く。

## テスト（`tests_rl28.rs`）

架空のデータだけで書く。DB は `db::open` → `db::migrate` → `db::load_sample`（RL21 と同じ）。`as_of` = `2027-01-14`。入力の CSV はテストの中で書く。

1. 入力: `summary/progress.csv`（`member,m-002,…`・`unit,u-fs-1,…`・`department,fs,…`）、`calls_check/calls_check.csv`（`scope_type,scope_id,…` で `member,m-005,…`・`unit,u-fs-2,…`・`department,fs,…`）、`calls_check/calls_check_days.csv`（`day,member_id,…` で `m-006` の 1 行と `member_id` 空の 1 行）、`summary/metrics.csv`。
   - `members/` の下は `m-002` だけ（`m-005`・`m-006` は照合のファイルにしか行が無いのでフォルダが無い）。`ViewsExport.members` は 1。
   - `units/u-fs-1/` などのユニットのフォルダに `calls_check.csv`・`calls_check_days.csv` が無い。`members/m-002/` にも無い。
   - `all/calls_check.csv`・`all/calls_check_days.csv` は元とバイト単位で同じ。
   - `index.csv` のメンバーの行は `m-002` だけ。
2. 設定を `''` にすると、照合のファイルは RL21 の決まりで分かれる（`members/m-005/calls_check.csv`・`members/m-006/calls_check_days.csv`・`units/u-fs-2/calls_check.csv` ができ、メンバーのフォルダは `m-002`・`m-005`・`m-006`）。`units/u-fs-2/calls_check.csv` は、ファイルがあるかだけでなく、行が元の順のまま `member,m-005,…`・`unit,u-fs-2,…` の 2 行であることまで比べる。
3. 設定を ` progress.csv , ,calls_check.csv`（前後の空白と空の要素）にすると、`progress.csv` と `calls_check.csv` が `all/` だけになる。`calls_check_days.csv` は RL21 の決まりで分かれる。メンバーのフォルダは `m-006` だけになる（`m-002` の行は管理向けだけになった `progress.csv` にしか無いので、「行のある」の数え方から管理向けのファイルを外していることもここで確かめる）。
4. 設定に `summary/progress.csv` か `progress` を入れるとエラーで、`out_dir` に何も残らない。設定の行を消してもエラー。
5. マイグレーションのあとに `views.manage_only_files` の行が `calls_check.csv,calls_check_days.csv` である。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（期待値を変えてよいのは上の 5 本だけ）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で 9〜12 月を分け、メンバーのフォルダが行のある人だけになったこと、照合の 2 ファイルが `all/` にだけあること、メンバーとユニットのファイルを合わせると `all/` の人の行（照合の 2 ファイルを除く）と同じになることを確かめる（結果は報告の中だけに書く）。

## やらないこと

- ユニットのフォルダを行のあるユニットだけにすること（決定はメンバーだけ）。
- 照合の書き出し（`export-calls-check`）そのものを変えること。
- `index.csv` の列を変えること。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
