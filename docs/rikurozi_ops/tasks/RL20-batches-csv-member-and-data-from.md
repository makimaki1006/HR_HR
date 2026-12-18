# RL20: 配布の回の書き出しに、配った相手とリストを足し、データの無い時期の回を外せるようにする

- ブランチ: `task/RL20-batches-csv-member-and-data-from`（`origin/main` から）
- 前提: RL19 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0015`
- 決まり: [`README.md`](README.md)
- 決定: なし。このタスクの中身はすべて設計役の案（オーナー未合意）。1 月のモック版で `batches.csv` をシートに貼れる形にするための直し。古い回を外すかはオーナーに確認中なので、外す日は [仮] の設定の値で持ち、既定は「外さない」にする

## 目的

2026-12-19 に、受け渡しの HubSpot と Zoom のファイル（期間 2026-09-01〜）を 1 つの DB に通し、RL19 のあとの `export-summary` で 9〜12 月の `batches.csv` を最後まで書き出せた。中身を見て、シートに貼る前に直したい所が 2 つあった。

1. **配った相手とリストが無い**: `batches.csv` の列は `batch_id,distributed_on,closes_on,…` だけで、誰に配った回か、どのリストの回かが分からない。設計 §1.1（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md)）の「メンバー: 配られたリストの回ごとの消化」「ユニット長: 回ごとの消化と、その後のアポ・商談の数」を出すには、人とリストの列が要る。`batch_id` は DB の中の番号なので、シートの側では引き直せない。
2. **データの無い時期の回が「架電 0」に見える**: 配布の回は取引担当の付け替えの履歴から作るので、受け渡しの期間より前（数年前から）の回もできる。一方、架電（Zoom・HubSpot の通話）は受け渡しの期間の分しか無い。そのため、期間より前に配った回は、配ってから期間の始まりまでの架電が数えられず、`deals_called` が実際より少なく（多くは 0 に）なる。RL08 は最後の回の `closes_on` を NULL にするので、何年も前に配った回が毎月の書き出しに残り続け、`deals_total` の合計の大半を占める。

## 触るファイル

`export_summary` の引数と CLI は変えない（外す日は設定から読む）。そのため既存の `export_summary` の呼び出し（`tests_rl14.rs`・`tests_rl17.rs`・`tests_rl18.rs`・`cli.rs`）は直さない。

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0015_batches_export.sql` | 新規。設定 1 行（下の 2） |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/summary_export.rs` | `batches.csv` に 2 列足す（下の 1）。設定で回を絞る（下の 2）。`BATCHES_HEADER` を 11 列に |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl20;` |
| `src/rikurozi_ops/tests_rl20.rs` | 新規 |
| `src/rikurozi_ops/tests_rl14.rs` | 下の「直してよい既存のテスト」の 1 か所だけ |
| `src/rikurozi_ops/tests_rl17.rs` | 下の「直してよい既存のテスト」の 4 か所だけ |
| `docs/rikurozi_ops/tasks/RL14-summary-export.md` | §2 の見出しと列の説明、行の絞り込みに設定の行を書き足す（「（2026-12-19 RL20 で追加）」と添える） |

### 直してよい既存のテスト

列を 2 つ足すので、`batches.csv` の見出しと行を文字列で比べている所だけ、期待値を 11 列に直す。**前の 9 列の値は変えない**。後ろに足す 2 列の値は、そのテストの DB の回の `ops_list_batch_deals.member_id`・`ops_lists.list_key` を下の 1 の決まりで読んだもの。ほかの期待値と呼び出しは変えない。

| ファイル:行（`origin/main` 時点） | テスト | 直す所 |
|---|---|---|
| `tests_rl14.rs:437` | `batches_csv_has_batch3_consumption` | 見出しの文字列を 11 列に（`&row[1..6]` の比べ方はそのまま） |
| `tests_rl17.rs:470-481` | RL17 テスト 3（行の絞り込み） | 見出しと 5 行の文字列の後ろに 2 列 |
| `tests_rl17.rs:502-511` | RL17 テスト 4（`outcome_days` = 30） | 見出しと 3 行の文字列の後ろに 2 列 |
| `tests_rl17.rs:806` | RL17 テスト 6 | 見出しの文字列を 11 列に |
| `tests_rl17.rs:858` | RL17 テスト 6 | 回 3 の行の `vec!` の後ろに 2 要素（`"m-002"`・`"hubspot_import:サンプル取り込み_2027-01"`） |

これ以外のテストが落ちたら、直さずに設計役に聞く。

## やること

### 1. 配った相手とリストの列

見出しを次にする（今の 9 列の後ろに 2 列）:

`batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key`

- `member_id`: その回の `ops_list_batch_deals.member_id` のうち **NULL でない値が 1 種類だけ** ならその値（NULL の取引が混ざっていても、NULL でない値が 1 種類ならその値）。NULL でない値が 0 種類・2 種類以上なら空（RL08 の自動の回は 1 人に配るので 1 種類になる。手で入れた回は空になりうる）。
- `list_key`: `ops_list_batches.list_id` → `ops_lists.list_key`。
- 2 列とも、ほかの文字の列と同じく `csv_field` を通す（本物の取り込みの名前には `,`・`"` が入りうる）。
- ほかの 9 列の値と、行の並び（`batch_id` の順）は変えない。

### 2. データの無い時期の回を外す（設定 `list_batch.export_from`、[仮]）

`0015`（`INSERT OR IGNORE`）:

| key | value | note |
|---|---|---|
| `list_batch.export_from` | （空） | [仮] batches.csv に出す回の配った日の下限（YYYY-MM-DD）。空なら外さない。受け渡しの期間の始まりを入れると、架電のデータが無い時期に配った回を外せる。外すかはオーナーに確認中（2026-12-19 設計役の案） |

- `export_summary` は、どのファイルも書く前の読む段（`read_batches` など）でこの行を読む（`progress.csv` を書いたあとに設定の誤りで止まる作りにしない）。値が空なら今と同じ。`YYYY-MM-DD` なら、RL14 §2・RL17 の行の決まりに加えて `distributed_on >= 値` の回だけを書く。
- 行が無い・値が空でも `YYYY-MM-DD` でもないときは、「設定 list_batch.export_from が無い、または形が違います（空か YYYY-MM-DD で指定してください）」で止め、何も書かない（`list_batch.outcome_days` と同じ扱い。CLI の終了コードは 1）。
- 値が `as_of` より後でもエラーにしない（行が 0 になるだけ）。
- `progress.csv`・`cs.csv`・`metrics.csv`・`calls_source.csv` には効かない。CLI の出力 `batches=N` は外したあとの行の数。
- 外した回は消さない（DB は変えない）。点検（RL13）にも足さない。
- `readonly::check_settings` には足さない（この設定を読むビューは無い）。

## テスト（`tests_rl20.rs`）

架空のデータだけで書く（`株式会社サンプル物流` など）。DB は RL14 の `batches_db` と同じ並びで作る（`tests_rl14.rs` の組み立ての関数は private なので、並びを写す: `db::open` → `db::migrate` → `db::load_sample` → `cli::load_sample_rl02` → 2 月の暦を足す）。`month` = `2027-02`、`as_of` = `2027-02-28`。このサンプルの回は次のとおり（期待値はこの値で書き、テストの中の SQL で引き直さない）。

| 回 | 配った日 | 取引の `member_id` | `list_key` |
|---|---|---|---|
| 1 | 2027-01-04 | `m-002`・`m-003` | `hubspot_import:サンプル取り込み_2027-01` |
| 2 | 2027-01-04 | `m-004` | `hubspot_pipeline:753186575` |
| 3 | 2027-02-01 | `m-002` | `hubspot_import:サンプル取り込み_2027-01` |

1. `batches.csv` の見出しが上の 11 列。後ろの 2 列が、回 1 は `,hubspot_import:サンプル取り込み_2027-01`（`member_id` は空。2 人に分かれた回）、回 2 は `m-004,hubspot_pipeline:753186575`、回 3 は `m-002,hubspot_import:サンプル取り込み_2027-01`。前の 9 列は、同じ DB の RL20 の前の値（RL14 のテストの期待値）と同じ。
2. 回を 2 つ `ops_list_batches`・`ops_list_batch_deals` に直接足す（配った日は 2027-02-01、`closes_on` は NULL）。
   - 取引の `member_id` が NULL と `m-002` の回 → `member_id` は `m-002`。
   - 取引の `member_id` がすべて NULL の回 → `member_id` は空。
   - どちらかの回のリストを、`list_key` に `,` と `"` を含む新しいリスト（例: `hubspot_import:サンプル,"物流"`）にし、その列が `csv_field` で囲まれて 1 列として読めること。
3. 設定が空（既定）のとき、行は回 1・2・3（とテスト 2 で足した回）で、RL20 の前と同じ。
4. 設定を `2027-02-01` にすると、回 1・回 2（配った日 2027-01-04）の行が無くなり、**回 3（配った日がちょうど 2027-02-01）は残る**。残った行の値は 3 と同じ。`progress.csv`・`cs.csv`・`metrics.csv`・`calls_source.csv` は 3 と同じ中身。
5. 設定を `2027/02/01` にすると、エラー（設定の名前を含む文）で何も書かない。行を消したときも同じ。CLI の `export-summary` は終了コード 1。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（上の「直してよい既存のテスト」以外の期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で、設定を受け渡しの期間の始まりにして 9〜12 月を書き出し、外れる回の数と所要時間を確かめる（結果は報告の中だけに書く）。

## やらないこと

- 回の作り方（RL08）・締め日・消化と結果の数え方を変えない。
- `export_summary` の引数と CLI の引数を変えない（外す日は設定で持つ）。
- 設定の既定を「外す」にしない（オーナーの答えが「外す」なら、そのとき値を入れる。答えが「外さない」なら空のまま）。
- 何年も前に配って締め日の無い回を、配った日ではなく「期間の始まりから数える」形に直すことはしない（`deals_total` が配った時点の取引のままなので、数え直すと意味が変わる。要るならオーナーに聞いてから別のタスクにする）。
- `list_key` に入る取り込みの名前を伏せることはしない（書き出しは手元にだけ置き、シートには数だけを貼る。設計 §5 の項目 5）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
